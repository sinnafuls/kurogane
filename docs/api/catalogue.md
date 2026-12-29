# Template catalogue

Game servers an admin adds with one click. Admins only, `404` for others.

| Request | Success | Errors |
| --- | --- | --- |
| `GET /admin/catalogue` | `200` list of `CatalogueEntry` | |
| `POST /admin/catalogue/{id}` | `201` `TemplateDetails`; body `{accept_root}` | `409 conflict` when it was added already, `422` on `accept_root` |

- The entries are part of the panel, so that adding one needs no network and gives what was tested: the community eggs
  that `tools/e2e-eggs.sh` installs and runs, without Paper, which Kurogane has a template of its own for. Their
  licences are in `THIRD_PARTY_NOTICES.md`.
- An entry has `id`, `name`, `description`, `group` (such as "Minecraft"), `needs_root`, `notes` (what the egg importer
  says under `review`) and `template_id`, the template made from it, or null.
- Adding one is importing its egg: the template has the source `egg` and can be changed and deleted like any other.
  Where `needs_root` is true, `install.root` is turned on, and `accept_root: true` is needed as for every template.
- Recorded as `template.create`, with `details.catalogue`, the entry's ID.
