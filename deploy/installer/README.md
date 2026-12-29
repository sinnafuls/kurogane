# Installer image

`ghcr.io/sinnafuls/kurogane-installer` is what install scripts of imported eggs run in. Eggs name a
community image for Debian 13 and install packages with `apt`, which needs root. This image has the
common ones built in, and its `apt`, `apt-get` and `dpkg` answer a script that is not root:

- `update`, `upgrade` without names, `clean` and `autoremove` without names say that there is nothing
  to do, and succeed.
- `install` succeeds if every package named is installed, or provided by one that is. Otherwise it
  names the missing ones and fails. A version, architecture or release it cannot give is missing.
- `dpkg --add-architecture` succeeds for an architecture that is set up.
- Anything else, and everything as root, goes to the real program.

The packages are in [`packages.txt`](packages.txt), which the egg importer is built with too. On arm64
the `lib32` and `:i386` ones are left out. Build and test with `tools/check.sh installer`.

## Publishing a new version

A node does not pull an image it already has, so a published tag is never replaced. After any change
to the image:

1. Raise the number in [`VERSION`](VERSION), in the same commit as the change.
2. Put the new tag in `web/src/lib/features/templates/starter.ts` (`tools/check.sh pins` checks it),
   and renew the expected egg reports:
   `UPDATE_REPORTS=1 cargo test -p kurogane-template --test eggs`.
3. Run the workflow "Publish the installer image" on `master`, before releasing a panel that names the
   tag. It refuses a number that is published.

The first time, also make the package public in its settings on GitHub, or nodes cannot pull it.

Templates keep the tag they were made with. To move one, change `install.image` in it.
