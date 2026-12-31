//! Importing an egg: the panel reads it and says what became of it, then the template is made.

use std::{io::Read, path::Path};

use anyhow::{Context, bail};
use kurogane_core::api::{
    CreateTemplate, EggImport, ImportEgg, ImportOutcome, NewTemplateSource, Template,
    TemplateDetails,
};
use serde::Serialize;

use crate::{api::Panel, servers, text};

/// The panel takes no longer egg.
const MOST_BYTES: u64 = 1024 * 1024;

fn read(file: &Path) -> anyhow::Result<String> {
    let mut egg = String::new();
    let context = || format!("could not read {}", file.display());
    let source: Box<dyn Read> = if file == Path::new("-") {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(std::fs::File::open(file).with_context(context)?)
    };
    source
        .take(MOST_BYTES + 1)
        .read_to_string(&mut egg)
        .with_context(context)?;
    if egg.len() as u64 > MOST_BYTES {
        bail!("an egg is at most 1 MiB");
    }
    Ok(egg)
}

#[derive(Serialize)]
struct Outcome<'a> {
    #[serde(flatten)]
    import: &'a EggImport,
    /// Null for `--dry-run`.
    template: Option<Template>,
}

fn report(import: &EggImport) -> std::io::Result<()> {
    text::line(&format!(
        "{} ({})",
        text::clean(&import.name),
        text::clean(&import.format)
    ))?;
    for item in &import.report {
        let outcome = match item.outcome {
            ImportOutcome::Converted => "converted",
            ImportOutcome::Review => "review",
            ImportOutcome::Dropped => "dropped",
        };
        let title = text::clean(&item.title);
        let field = item.field.as_deref().map(text::clean);
        let field = field.map_or_else(String::new, |field| format!(" [{field}]"));
        text::line(&format!("{outcome:10}{title}{field}"))?;
        text::line(&format!("          {}", text::clean(&item.detail)))?;
    }
    Ok(())
}

pub async fn import(panel: &Panel, file: &Path, dry_run: bool, json: bool) -> anyhow::Result<()> {
    let egg = read(file)?;
    let path = "admin/templates/import-egg";
    let import: EggImport = match panel.post(path, &ImportEgg { egg }).await {
        // What the panel answers to anyone who may not do this.
        Err(error) if servers::is_not_found(&error) => {
            return Err(error.context("importing an egg needs an admin's key"));
        }
        import => import?,
    };
    if !json {
        report(&import)?;
    }
    let template = if dry_run {
        None
    } else {
        let create = CreateTemplate {
            yaml: import.yaml.clone(),
            source: NewTemplateSource::Egg,
            // The importer never turns a root install on.
            accept_root: false,
            group_id: None,
        };
        let created: TemplateDetails = panel.post("admin/templates", &create).await?;
        Some(created.template)
    };
    if json {
        return text::print_json(&Outcome {
            import: &import,
            template,
        });
    }
    match template {
        Some(template) => eprintln!(
            "Template {} created, ID {}.",
            text::clean(&template.name),
            template.id
        ),
        None => eprintln!("Nothing was created."),
    }
    Ok(())
}
