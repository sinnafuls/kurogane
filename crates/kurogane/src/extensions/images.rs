//! `image.list` and `image.set`: the images of the server of a call, changed as on its Startup
//! page.

use kurogane_core::{Permission, extensions::Grant};
use kurogane_db::audit::Actor;
use serde_json::{Value, json};

use super::host::{Host, Who, forbidden};
use crate::{Problem, api::servers as server_api};

pub(super) async fn list(host: &Host) -> Result<Value, Problem> {
    host.need(Grant::ImageWrite)?;
    let id = host.server()?;
    match &host.who {
        Who::Person { caller, .. } => {
            server_api::load_for(&host.state, caller, id, Permission::StartupRead).await?;
        }
        Who::Schedule { .. } => {
            host.unattended(id).await?;
        }
        Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
    }
    let (images, current) = server_api::images_of(&host.state, id).await?;
    Ok(images
        .into_iter()
        .map(|entry| {
            let now = entry.image == current;
            json!({ "label": entry.label, "image": entry.image, "current": now })
        })
        .collect())
}

pub(super) async fn set(host: &Host, image: String) -> Result<Value, Problem> {
    host.need(Grant::ImageWrite)?;
    let id = host.server()?;
    let mut schedule = None;
    let (row, actor) = match &host.who {
        Who::Person { caller, actor } => {
            let (row, _) =
                server_api::load_for(&host.state, caller, id, Permission::StartupWrite).await?;
            (row, actor.clone())
        }
        Who::Schedule { name } => {
            schedule = Some(name.as_str());
            (host.unattended(id).await?, Actor::system())
        }
        Who::Nobody => return Err(forbidden("Nobody is acting in an event.")),
    };
    let by = [
        ("extension", Some(host.extension.as_str())),
        ("schedule", schedule),
    ];
    server_api::set_image(&host.state, row, actor, image, by).await?;
    Ok(Value::Null)
}
