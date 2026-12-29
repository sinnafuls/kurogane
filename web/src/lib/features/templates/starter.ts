/** What a new template starts as: one the panel accepts, to be changed into the game's own. */
export const starter = `schema: kurogane/v1
name: My game
# Two letters for the template's tile.
symbol: Mg
capabilities: []
# Image by label. The first one is the default.
images:
  Default: ghcr.io/pterodactyl/yolks:debian
startup: ./server --port {{SERVER_PORT}} --name "{{SERVER_NAME}}"
# The server counts as running once a line of its output contains this.
ready:
  contains: "Server started"
# Either a command to type into the console, or a signal: SIGINT, SIGTERM or SIGQUIT.
stop:
  signal: SIGINT
  timeout: 30s
install:
  image: ghcr.io/sinnafuls/kurogane-installer:1
  entrypoint: bash
  script: |
    #!/bin/bash
    echo "Nothing to install yet"
  timeout: 10m
variables:
  - key: SERVER_NAME
    label: Server name
    description: Shown to players in the server list.
    default: My server
    editable: true
    rules: { type: string, min: 1, max: 64 }
config_files: []
`;
