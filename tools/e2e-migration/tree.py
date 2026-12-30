"""Files for tools/e2e-migration.sh.

tree.py fill <alpha|bravo|charlie|delta> <directory>   makes the files of one server
tree.py manifest <directory>                           one JSON line for everything below it
tree.py compare <source manifest> <copy manifest>      fails unless the copy is what it should be
"""

import hashlib
import json
import os
import stat
import sys


def write(path, data, mode=0o644, modified=None):
    with open(path, "wb") as file:
        file.write(data)
    os.chmod(path, mode)
    if modified is not None:
        os.utime(path, (modified, modified))


def random_file(path, mib):
    with open(path, "wb") as file:
        for _ in range(mib):
            file.write(os.urandom(1 << 20))


def fill(which, root):
    os.chdir(os.fsencode(root))
    if which == "alpha":
        write(b"server.sh", b'echo "Done ($GREETING $TICKS $HIDDEN_TOKEN)"\n'
              b'while read -r line; do [ "$line" = stop ] && exit 0; echo "got $line"; done\n', 0o755)
        os.makedirs(b"data/random")
        for n in range(64):
            random_file(b"data/random/%02d.bin" % n, 1)
        random_file(b"data/large.bin", 768)
        for folder in range(30):
            os.makedirs(b"many/%02d" % folder)
            for n in range(100):
                write(b"many/%02d/%03d.txt" % (folder, n), os.urandom(n))
        # What the egg hides, and names that only look like it.
        os.makedirs(b"nested/deeper")
        os.makedirs(b"private")
        for hidden in (b"secret.txt", b"nested/secret.txt", b"id.key", b"private/inside.txt"):
            write(hidden, b"hidden\n")
        write(b"nested/secret.txt.bak", b"not hidden\n")
        write(b"nested/deeper/key.txt", b"not hidden\n")
    elif which == "bravo":
        os.makedirs(b"empty/inner/innermost")
        os.makedirs(b"empty-private", mode=0o700)
        names = [
            "Ünïcödé 文件 🎮.txt", "with  two spaces", "trailing space ", "-rf", "--", "...", ".hidden",
            "a'b\"c", "back\\slash", "star*?[x]", "semi;$(colon)`", "new\nline", "tab\there", "%20%2F#?&",
            "nfc-é", "nfd-e\u0301", "CaseSame", "casesame", "a" * 255, "ü" * 127,
        ]
        os.makedirs("odd names/Ordner ñ")
        for n, name in enumerate(names):
            write(os.fsencode("odd names/" + name), b"%d\n" % n)
            write(os.fsencode("odd names/Ordner ñ/" + name), os.urandom(32))
        write(b"odd names/not-utf8-\xff\xfe", b"raw name\n")
        os.makedirs(b"modes")
        for mode in (0o000, 0o400, 0o444, 0o600, 0o640, 0o664, 0o666, 0o700, 0o755, 0o777, 0o111):
            write(b"modes/%04o" % mode, os.urandom(64), mode)
        os.makedirs(b"times")
        # 1970, before and after 32 bits signed run out, and a time with a fraction.
        for n, when in enumerate((1, 86400, 315532800, 946684799.75, 2147483647, 2208988800, 4102444800)):
            write(b"times/%d" % n, b"when\n", modified=when)
        write(b"empty-file", b"")
        write(b"exactly-one-read", os.urandom(32768))
        write(b"one-more-than-a-read", os.urandom(32769))
        deep = b"/".join([b"d"] * 40)
        os.makedirs(deep)
        write(deep + b"/bottom", b"deep\n")
        os.symlink(b"../empty-file", b"modes/link")
        # Folders with modes and times of their own, once nothing more is made in them.
        os.makedirs(b"folders/read-only")
        write(b"folders/read-only/file", b"x\n")
        for path, mode in ((b"folders/read-only", 0o555), (b"folders/sticky", 0o1777), (b"folders/closed", 0o000)):
            os.makedirs(path, exist_ok=True)
            os.chmod(path, mode)
        for path in (b"folders/read-only", b"folders/sticky", b"folders/closed", b"empty/inner", b"empty"):
            os.utime(path, (1234567890, 1234567890))
    elif which == "charlie":
        write(b"eula.txt", b"eula=true\n")
        write(b"server.properties", b"server-port=26502\n")
        os.makedirs(b"world/region")
        for n in range(8):
            random_file(b"world/region/r.%d.mca" % n, 2)
        os.symlink(b"eula.txt", b"link-to-file")
        os.symlink(b"world", b"link-to-folder")
        os.symlink(b"/etc/passwd", b"link-outside")
        os.symlink(b"../../..", b"world/link-up")
        os.symlink(b"nowhere", b"link-dangling")
    else:
        write(b"config.yml", b"listeners: []\n")


def walk(folder, below=b""):
    for name in sorted(os.listdir(os.path.join(folder, below))):
        relative = os.path.join(below, name)
        full = os.path.join(folder, relative)
        info = os.lstat(full)
        entry = {
            "path": relative.decode("utf-8", "surrogateescape"),
            "mode": stat.S_IMODE(info.st_mode),
            "uid": info.st_uid,
            "gid": info.st_gid,
            "mtime_ns": info.st_mtime_ns,
        }
        if stat.S_ISLNK(info.st_mode):
            entry.update(type="link", target=os.fsdecode(os.readlink(full)))
        elif stat.S_ISDIR(info.st_mode):
            entry["type"] = "folder"
        elif stat.S_ISREG(info.st_mode):
            digest = hashlib.sha256()
            with open(full, "rb") as file:
                while block := file.read(1 << 20):
                    digest.update(block)
            entry.update(type="file", size=info.st_size, sha256=digest.hexdigest())
        else:
            entry["type"] = "other"
        yield entry
        if entry["type"] == "folder":
            yield from walk(folder, relative)


def read(path):
    with open(path, encoding="ascii") as file:
        return {entry["path"]: entry for entry in map(json.loads, file)}


def hidden(path):
    """What the denylist of egg.json hides, as Wings reads it."""
    parts = path.split("/")
    return parts[0] == "private" or parts[-1] == "secret.txt" or parts[-1].endswith(".key")


def left_out(entry, denylist):
    """Why the contract (or, for names, the daemon) says it is not copied."""
    if entry["type"] == "link":
        return "link"
    if any("\udc80" <= c <= "\udcff" for c in entry["path"]):
        return "name"
    if denylist and hidden(entry["path"]):
        return "hidden"
    return None


def compare(source_file, copy_file, denylist):
    source, copy = read(source_file), read(copy_file)
    problems, excluded = [], {}
    for path, entry in source.items():
        why = left_out(entry, denylist)
        # A folder that the denylist hides may be left out with all that is in it.
        if why:
            excluded.setdefault(why, []).append(path)
            if path in copy:
                problems.append(f"{path!r}: copied, but it should have been left out ({why})")
            continue
        other = copy.get(path)
        if other is None:
            problems.append(f"{path!r}: missing from the copy")
            continue
        for field in ("type", "mode", "size", "sha256"):
            if entry.get(field) != other.get(field):
                problems.append(f"{path!r}: {field} is {other.get(field)!r}, not {entry.get(field)!r}"
                                + (" (modes in octal: %o, not %o)" % (other["mode"], entry["mode"])
                                   if field == "mode" else ""))
        # SFTP carries whole seconds.
        if entry["mtime_ns"] // 10**9 != other["mtime_ns"] // 10**9:
            problems.append(f"{path!r}: mtime is {other['mtime_ns'] // 10**9}, not {entry['mtime_ns'] // 10**9}")
    for path in copy.keys() - source.keys():
        problems.append(f"{path!r}: in the copy, but not on the source")
    owners = sorted({(e["uid"], e["gid"]) for e in copy.values()})
    kinds = [e["type"] for e in copy.values()]
    print(f"compared {len(copy)} entries ({kinds.count('file')} files, {kinds.count('folder')} folders, "
          f"{sum(e.get('size', 0) for e in copy.values())} bytes), owners {owners}, "
          f"left out {({why: len(paths) for why, paths in excluded.items()})}", file=sys.stderr)
    for problem in problems[:40]:
        print(problem, file=sys.stderr)
    if len(problems) > 40:
        print(f"... and {len(problems) - 40} more", file=sys.stderr)
    json.dump(excluded, sys.stdout)
    return 1 if problems else 0


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "fill":
        fill(sys.argv[2], sys.argv[3])
    elif command == "manifest":
        for found in walk(os.fsencode(sys.argv[2])):
            print(json.dumps(found))
    else:
        sys.exit(compare(sys.argv[2], sys.argv[3], "--denylist" in sys.argv))
