# Git deploy

The page for [`docs/api/git.md`](../../docs/api/git.md). The panel keeps the keys, fetches the repository and deploys it; the
module only passes the page's requests on. Its one grant is `git`.

A deploy key is added at the repository host without write access. The webhook is sent as JSON with the secret that the page
shows once; GitHub, Gitea and Forgejo sign it as the panel expects.
