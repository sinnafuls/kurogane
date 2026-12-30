//! What the fetch and the pack parsers refuse, and one test for each source on the internet.

use std::io::Write as _;

use axum::{Router, response::Redirect, routing::get};
use kurogane_core::content::{Loader, Source};
use sha2::{Digest, Sha256, Sha512};

use super::{
    Call, Download, FetchFault, Fit, Hash, Kind, PACK_HOSTS, Search, Sources, Version, curseforge,
    ftb, hangar, header_of, modrinth,
    pack::{self, BadPack},
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn fake() -> (u16, Sources) {
    let router = Router::new()
        .route("/file", get(|| async { "content" }))
        .route("/moved", get(|| async { Redirect::temporary("/file") }))
        .route(
            "/away",
            get(|| async { Redirect::temporary("https://example.com/file") }),
        )
        .route(
            "/plain",
            get(|| async { Redirect::temporary("http://cdn.modrinth.com/file") }),
        )
        .route(
            "/chunked",
            get(|| async {
                let pieces = futures_util::stream::iter(["cont"; 3].map(Ok::<_, std::io::Error>));
                axum::body::Body::from_stream(pieces)
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = listener.local_addr().expect("an address").port();
    tokio::spawn(async move { axum::serve(listener, router).await });
    (port, Sources::on_localhost(port))
}

#[tokio::test]
async fn a_file_is_taken_only_as_it_was_published_from_the_listed_hosts() {
    let (port, sources) = fake().await;
    let url = |path: &str| format!("http://127.0.0.1:{port}/{path}");
    let fetch = async |path: &str, max: u64, hash: &str| {
        let hashes = [Hash::Sha256(hash.to_owned())];
        sources
            .fetch(&url(path), PACK_HOSTS, max, &hashes, None)
            .await
    };
    let right = hex(&Sha256::digest(b"content"));
    assert_eq!(fetch("moved", 7, &right).await, Ok(b"content".to_vec()));
    assert_eq!(fetch("file", 6, &right).await, Err(FetchFault::TooLarge));
    assert_eq!(fetch("chunked", 7, &right).await, Err(FetchFault::TooLarge));
    assert_eq!(fetch("away", 7, &right).await, Err(FetchFault::Host));
    assert_eq!(fetch("plain", 7, &right).await, Err(FetchFault::Host));
    let wrong = hex(&Sha256::digest(b"other"));
    assert_eq!(fetch("file", 7, &wrong).await, Err(FetchFault::Hash));
    assert_eq!(fetch("file", 7, "abc").await, Err(FetchFault::Hash));
}

#[tokio::test]
async fn outside_a_test_only_https_on_a_listed_host_is_fetched() {
    let sources = Sources::default();
    for url in [
        "http://cdn.modrinth.com/a",
        "https://cdn.modrinth.com.example.com/a",
        "https://user@cdn.modrinth.com/a",
        "https://cdn.modrinth.com:8443/a",
        "https://127.0.0.1/a",
        "https://evilfeed-the-beast.com/a",
        "file:///etc/passwd",
    ] {
        let fetched = sources.fetch(url, PACK_HOSTS, 1, &[], None).await;
        assert_eq!(fetched, Err(FetchFault::Host), "{url}");
    }
}

#[test]
fn the_key_is_for_one_download_host() {
    let key_from = curseforge::key_from;
    assert_eq!(
        key_from("https://edge.forgecdn.net/files/1/2/a.jar"),
        Some(Source::Curseforge)
    );
    for url in [
        "https://mediafilez.forgecdn.net/files/1/2/a.jar",
        "http://edge.forgecdn.net/a",
        "https://edge.forgecdn.net.example.com/a",
        "https://example.com/https://edge.forgecdn.net/",
    ] {
        assert_eq!(key_from(url), None, "{url}");
    }
    let file = |url: &str| {
        Download::new(
            url.to_owned(),
            "a.jar".to_owned(),
            Vec::new(),
            super::FILE_HOSTS,
            1,
        )
    };
    let keyed = file("https://edge.forgecdn.net/files/1/2/a.jar");
    // A pack's own list gets neither the key nor the host.
    for of in [Download::of_pack, Download::of_mrpack] {
        let listed = of(keyed.url.clone(), "a.jar".to_owned(), Vec::new(), 1);
        assert_eq!(listed.key_from, None);
        assert!(
            !listed
                .hosts
                .iter()
                .any(|host| host.ends_with("forgecdn.net"))
        );
    }
    assert_eq!(keyed.key_from, Some(Source::Curseforge));
    assert_eq!(keyed.hosts[0], "edge.forgecdn.net");
    assert_eq!(file("https://cdn.modrinth.com/a.jar").key_from, None);
    let header = header_of(Source::Curseforge, "very-secret").expect("a header");
    assert!(!format!("{header:?}").contains("very-secret"));
}

fn index(path: &str) -> Vec<u8> {
    serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1.0",
        "name": "Made up",
        "files": [
            {
                "path": path,
                "hashes": { "sha1": "a".repeat(40), "sha512": "b".repeat(128) },
                "downloads": [
                    "https://example.com/elsewhere.jar",
                    "https://cdn.modrinth.com/data/x/a.jar"
                ],
                "fileSize": 7
            },
            {
                "path": "mods/client.jar",
                "hashes": { "sha1": "a".repeat(40), "sha512": "b".repeat(128) },
                "env": { "client": "required", "server": "unsupported" },
                "downloads": ["https://cdn.modrinth.com/data/x/c.jar"],
                "fileSize": 7
            }
        ],
        "dependencies": { "minecraft": "1.21.1", "fabric-loader": "0.16.0" }
    })
    .to_string()
    .into_bytes()
}

#[test]
fn an_index_gives_what_a_server_takes_and_no_path_that_leads_out() {
    let read = pack::parse_index(&index("mods/a.jar")).expect("an index");
    assert_eq!(read.loader, Some(Loader::Fabric));
    assert_eq!(read.loader_version.as_deref(), Some("0.16.0"));
    assert_eq!(read.minecraft.as_deref(), Some("1.21.1"));
    assert_eq!(read.files.len(), 1);
    assert_eq!(read.files[0].path, "mods/a.jar");
    assert_eq!(
        read.files[0].urls,
        ["https://cdn.modrinth.com/data/x/a.jar"]
    );
    for path in [
        "../a.jar",
        "mods/../../a.jar",
        "/etc/a",
        "C:/a",
        "mods\\..\\a",
        "mods//a.jar",
        "a\u{0}b",
        "",
    ] {
        assert_eq!(
            pack::parse_index(&index(path)).map(|_| ()),
            Err(BadPack::Path),
            "{path:?}"
        );
    }
}

#[test]
fn a_mrpack_takes_nothing_from_curseforges_hosts() {
    let index = String::from_utf8(index("mods/a.jar")).expect("text");
    for url in [
        "https://edge.forgecdn.net/files/1/2/a.jar",
        "https://mediafilez.forgecdn.net/files/1/2/a.jar",
        "https://files.feed-the-beast.com/a.jar",
    ] {
        let json = index.replace("https://cdn.modrinth.com/data/x/a.jar", url);
        let read = pack::parse_index(json.as_bytes());
        assert_eq!(read.map(|_| ()), Err(BadPack::Unreadable), "{url}");
    }
}

#[test]
fn a_manifest_gives_its_loader_memory_and_files() {
    let mut manifest = serde_json::json!({
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "Made up",
        "version": "2",
        "minecraft": {
            "version": "1.20.1",
            "modLoaders": [{ "id": "forge-47.4.0", "primary": true }],
            "recommendedRam": 6144
        },
        "files": [{ "projectID": 1, "fileID": 2, "required": true }]
    });
    let read = pack::parse_manifest(manifest.to_string().as_bytes()).expect("a manifest");
    assert_eq!(read.loader, Some(Loader::Forge));
    assert_eq!(read.loader_version.as_deref(), Some("47.4.0"));
    assert_eq!(read.memory_bytes, Some(6144 * 1024 * 1024));
    assert_eq!(read.overrides, "overrides");
    assert_eq!(read.files[0].file_id, 2);
    manifest["overrides"] = serde_json::json!("../..");
    let read = pack::parse_manifest(manifest.to_string().as_bytes());
    assert_eq!(read.map(|_| ()), Err(BadPack::Path));
}

fn zipped(name: &str, content: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file(name, options).expect("an entry");
    zip.write_all(content).expect("its content");
    zip.finish().expect("an archive").into_inner()
}

#[test]
fn only_the_named_entry_is_read_and_never_much_of_it() {
    let archive = zipped(pack::CURSEFORGE_MANIFEST, b"{}");
    let read = |name| pack::read_entry(&archive, name);
    assert_eq!(read(pack::CURSEFORGE_MANIFEST), Ok(b"{}".to_vec()));
    assert_eq!(read(pack::MODRINTH_INDEX), Err(BadPack::Unreadable));
    let bomb = zipped(pack::CURSEFORGE_MANIFEST, &vec![b' '; 17 * 1024 * 1024]);
    assert!(bomb.len() < 100_000);
    assert_eq!(
        pack::read_entry(&bomb, pack::CURSEFORGE_MANIFEST),
        Err(BadPack::TooLarge)
    );
}

#[tokio::test]
async fn a_hash_that_is_none_is_not_taken_from_a_source() {
    let bad = "../../../../etc/passwd";
    let digits = "g".repeat(40);
    let answer = |body: serde_json::Value| get(move || async move { axum::Json(body) });
    let router = Router::new()
        .route(
            "/modrinth/version/v",
            answer(serde_json::json!({
                "id": "v", "project_id": "p", "version_number": "1", "version_type": "release",
                "files": [{ "filename": "a.jar", "url": "https://cdn.modrinth.com/a.jar",
                            "size": 1, "hashes": { "sha1": bad, "sha512": "ab" } }]
            })),
        )
        .route(
            "/curseforge/mods/1",
            answer(serde_json::json!({ "data": {
                "id": 1, "gameId": 432, "name": "A", "links": {}
            } })),
        )
        .route(
            "/curseforge/mods/1/files/2",
            answer(serde_json::json!({ "data": {
                "id": 2, "modId": 1, "displayName": "1", "fileName": "a.jar",
                "downloadUrl": "https://edge.forgecdn.net/a.jar",
                "hashes": [{ "value": digits, "algo": 1 }]
            } })),
        )
        .route(
            "/hangar/projects/p",
            answer(serde_json::json!({
                "id": 7, "name": "p", "namespace": { "owner": "a", "slug": "p" }
            })),
        )
        .route(
            "/hangar/projects/p/versions/3",
            answer(serde_json::json!({
                "id": 3, "projectId": 7, "name": "1", "createdAt": "2026-01-01T00:00:00Z",
                "channel": { "name": "Release" },
                "downloads": { "PAPER": {
                    "downloadUrl": "https://hangarcdn.papermc.io/a.jar",
                    "fileInfo": { "name": "a.jar", "sizeBytes": 1, "sha256Hash": bad }
                } }
            })),
        )
        .route(
            "/ftb/public/modpack/1/2",
            answer(serde_json::json!({ "files": [{
                "path": "./mods", "name": "a.jar", "url": "https://files.feed-the-beast.com/a",
                "sha1": digits
            }] })),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let port = listener.local_addr().expect("an address").port();
    tokio::spawn(async move { axum::serve(listener, router).await });
    let sources = Sources::on_localhost(port);
    let call = |api| Call { api, key: None };
    let taken = |version: Version| version.file.expect("a file").hashes;

    let found = modrinth::version(&call(&sources.modrinth), "p", "v").await;
    assert_eq!(taken(found.expect("Modrinth")), []);
    let found = curseforge::version(&call(&sources.curseforge), 1, 2).await;
    assert_eq!(taken(found.expect("CurseForge")), []);
    let found = hangar::version(&call(&sources.hangar), "p", 3).await;
    assert_eq!(taken(found.expect("Hangar")), []);
    let found = ftb::files(&call(&sources.ftb), 1, 2).await;
    assert!(found.is_err(), "FTB: {found:?}");
}

// The sources themselves. `cargo test -p kurogane --lib content -- --ignored`.

fn find(
    kind: Kind,
    text: &str,
    loader: Option<Loader>,
    game_version: Option<&'static str>,
) -> (String, Fit<'static>) {
    (
        text.to_owned(),
        Fit {
            kind,
            loader,
            game_version,
        },
    )
}

/// Downloads the file of a version, which checks its hashes.
async fn download(sources: &Sources, version: &Version, key: Option<&str>) -> Vec<u8> {
    let download = version.download("mods/x.jar").expect("a file");
    let key = key
        .filter(|_| download.key_from.is_some())
        .and_then(|key| header_of(Source::Curseforge, key))
        .map(|(_, value)| value);
    let hosts: Vec<&str> = download.hosts.iter().map(String::as_str).collect();
    sources
        .fetch(
            &download.url,
            &hosts,
            download.max_bytes,
            &download.hashes,
            key,
        )
        .await
        .expect("the published file")
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn modrinth_live() {
    let sources = Sources::default();
    let call = Call {
        api: &sources.modrinth,
        key: None,
    };
    let (text, fit) = find(
        Kind::Mods,
        "fabric-api",
        Some(Loader::Fabric),
        Some("1.21.1"),
    );
    let search = Search {
        text: &text,
        fit,
        page: 1,
    };
    let found = modrinth::search(&call, &search).await.expect("a search");
    assert!(found.hits.iter().any(|hit| hit.item.title == "Fabric API"));
    let project = modrinth::project(&call, Kind::Mods, "fabric-api")
        .await
        .expect("a project");
    let versions = modrinth::versions(&call, &project.id, &fit)
        .await
        .expect("versions");
    let version = modrinth::version(&call, &project.id, &versions[0].info.id)
        .await
        .expect("a version");
    let bytes = download(&sources, &version, None).await;
    let hash = hex(&Sha512::digest(&bytes));
    let found = modrinth::by_hash(&call, "sha512", std::slice::from_ref(&hash))
        .await
        .expect("a lookup");
    assert_eq!(found[&hash].info.project_id, project.id);

    let pack = modrinth::project(&call, Kind::Modpacks, "fabulously-optimized")
        .await
        .expect("a pack");
    let all = find(Kind::Modpacks, "", None, None).1;
    let versions = modrinth::versions(&call, &pack.id, &all)
        .await
        .expect("versions");
    let archive = download(&sources, &versions[0], None).await;
    let json = pack::read_entry(&archive, pack::MODRINTH_INDEX).expect("an index");
    let index = pack::parse_index(&json).expect("an index that reads");
    assert!(index.loader.is_some() && !index.files.is_empty());
}

/// `MurmurHash2` of the file without its white space, as CurseForge takes it.
fn fingerprint(file: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let data: Vec<u8> = file
        .iter()
        .copied()
        .filter(|b| ![9, 10, 13, 32].contains(b))
        .collect();
    let mix = |k: u32| {
        let k = k.wrapping_mul(M);
        (k ^ (k >> 24)).wrapping_mul(M)
    };
    let (chunks, rest) = data.as_chunks::<4>();
    let mut h = 1 ^ u32::try_from(data.len()).expect("a small file");
    for chunk in chunks {
        h = h.wrapping_mul(M) ^ mix(u32::from_le_bytes(*chunk));
    }
    if !rest.is_empty() {
        let mut tail = [0; 4];
        tail[..rest.len()].copy_from_slice(rest);
        h = (h ^ u32::from_le_bytes(tail)).wrapping_mul(M);
    }
    h = (h ^ (h >> 13)).wrapping_mul(M);
    h ^ (h >> 15)
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn curseforge_live() {
    let key = std::env::var("CURSEFORGE_KEY").expect("CURSEFORGE_KEY");
    let header = header_of(Source::Curseforge, &key).expect("a header");
    let sources = Sources::default();
    let call = Call {
        api: &sources.curseforge,
        key: Some(&header),
    };
    curseforge::test(&call).await.expect("an accepted key");
    let wrong = header_of(Source::Curseforge, "not-a-key").expect("a header");
    let refused = curseforge::test(&Call {
        api: &sources.curseforge,
        key: Some(&wrong),
    })
    .await;
    assert_eq!(refused, Err(super::Fault::Refused));

    let (text, fit) = find(Kind::Mods, "jei", Some(Loader::Neoforge), Some("1.21.1"));
    let search = Search {
        text: &text,
        fit,
        page: 1,
    };
    assert!(
        !curseforge::search(&call, &search)
            .await
            .expect("a search")
            .hits
            .is_empty()
    );
    let quilt = find(Kind::Mods, "", Some(Loader::Quilt), Some("1.21.1")).1;
    let search = Search {
        text: "",
        fit: quilt,
        page: 1,
    };
    assert!(
        !curseforge::search(&call, &search)
            .await
            .expect("a search")
            .hits
            .is_empty()
    );
    curseforge::project(&call, Kind::Mods, 238_222)
        .await
        .expect("a project");
    let versions = curseforge::versions(&call, 238_222, &fit)
        .await
        .expect("versions");
    let id = versions[0].info.id.parse().expect("a number");
    let version = curseforge::version(&call, 238_222, id)
        .await
        .expect("a version");
    let bytes = download(&sources, &version, Some(&key)).await;
    let print = fingerprint(&bytes).to_string();
    let found = curseforge::by_fingerprint(&call, std::slice::from_ref(&print))
        .await
        .expect("a lookup");
    assert_eq!(found[&print].info.project_id, "238222");
    let found = curseforge::by_ids(&call, &[id, 999_999_999])
        .await
        .expect("files by ID");
    assert_eq!(found.len(), 1);

    let palworld = find(Kind::Palworld, "", None, None).1;
    let search = Search {
        text: "",
        fit: palworld,
        page: 1,
    };
    let found = curseforge::search(&call, &search).await.expect("a search");
    let mod_id = found.hits[0].item.project_id.parse().expect("a number");
    let versions = curseforge::versions(&call, mod_id, &palworld)
        .await
        .expect("versions");
    assert!(!versions.is_empty());

    let search = Search {
        text: "Fabulously Optimized",
        fit: find(Kind::Modpacks, "", None, None).1,
        page: 1,
    };
    let found = curseforge::search(&call, &search).await.expect("a search");
    let pack_id = found.hits[0].item.project_id.parse().expect("a number");
    let versions = curseforge::versions(&call, pack_id, &search.fit)
        .await
        .expect("versions");
    let version = versions.iter().find(|v| !v.info.blocked).expect("a file");
    let archive = download(&sources, version, Some(&key)).await;
    let json = pack::read_entry(&archive, pack::CURSEFORGE_MANIFEST).expect("a manifest");
    let manifest = pack::parse_manifest(&json).expect("a manifest that reads");
    assert!(manifest.loader.is_some() && !manifest.files.is_empty());
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn ftb_live() {
    let sources = Sources::default();
    let call = Call {
        api: &sources.ftb,
        key: None,
    };
    ftb::test(&call).await.expect("an answer");
    let fit = find(Kind::Modpacks, "", None, None).1;
    for text in ["", "stone"] {
        let search = Search { text, fit, page: 1 };
        assert!(
            !ftb::search(&call, &search)
                .await
                .expect("a search")
                .hits
                .is_empty()
        );
    }
    let project = ftb::project(&call, 130).await.expect("a pack");
    assert!(project.icon_url.is_some());
    let versions = ftb::versions(&call, 130).await.expect("versions");
    let id = versions[0].info.id.parse().expect("a number");
    ftb::version(&call, 130, id).await.expect("a version");
    let needs = ftb::needs(&call, 130, id).await.expect("its needs");
    assert!(needs.loader_version.is_some() && needs.memory_bytes.is_some());
    let files = ftb::files(&call, 130, id).await.expect("its files");
    for prefix in [
        "https://files.feed-the-beast.com/",
        "https://edge.forgecdn.net/",
    ] {
        let file = files
            .iter()
            .filter(|file| file.url.starts_with(prefix))
            .min_by_key(|file| file.size_bytes)
            .expect("a file on that host");
        sources
            .fetch(
                &file.url,
                super::FILE_HOSTS,
                file.size_bytes,
                &file.hashes,
                None,
            )
            .await
            .expect("the published file");
    }
}

#[tokio::test]
#[ignore = "needs the internet"]
async fn hangar_live() {
    let sources = Sources::default();
    let call = Call {
        api: &sources.hangar,
        key: None,
    };
    let (text, fit) = find(
        Kind::Plugins,
        "ViaVersion",
        Some(Loader::Paper),
        Some("1.21.1"),
    );
    let search = Search {
        text: &text,
        fit,
        page: 1,
    };
    let found = hangar::search(&call, &search).await.expect("a search");
    assert!(found.hits.iter().any(|hit| hit.item.title == "ViaVersion"));
    let project = hangar::project(&call, "ViaVersion")
        .await
        .expect("a project");
    let versions = hangar::versions(&call, &project.id, &fit)
        .await
        .expect("versions");
    let id = versions[0].info.id.parse().expect("a number");
    let version = hangar::version(&call, &project.id, id)
        .await
        .expect("a version");
    let bytes = download(&sources, &version, None).await;
    let hash = hex(&Sha256::digest(&bytes));
    let found = hangar::by_hash(&call, std::slice::from_ref(&hash))
        .await
        .expect("a lookup");
    assert_eq!(found[&hash].info.project_id, project.id);
}
