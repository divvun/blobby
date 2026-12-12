# blobby

Storage for speech data. Each language has its own store, a container in one Azure Blob Storage
account. People sign in with GitHub. Members of the server's access team can read and upload in
every store; members of its admin team can also delete files, and create and remove stores. Files
are never overwritten: uploads can only create new files, and only admins can delete.

Clients talk to Azure directly through short-lived links the server signs, so the server never
handles the audio itself, and tools such as azcopy, rclone, and DVC work with the same links.

## Crates

| Crate | Purpose |
| --- | --- |
| [`blobby-core`](crates/blobby-core) | Store names, blob paths, manifests, and the API types the server and CLI share |
| [`blobby-azure`](crates/blobby-azure) | Signed container links and blob calls against Azure Blob Storage |
| [`blobby-server`](crates/blobby-server) | The server: GitHub login, team permissions, and link signing; see [`blobby.example.styx`](blobby.example.styx) for its configuration |
| [`blobby-cli`](crates/blobby-cli) | The `blobby` command people and scripts use |
| [`blobby-test-support`](crates/blobby-test-support) | Stand-ins for GitHub and connections to the Docker test services, for tests and local trials; never published |

## The web viewer's look

The viewer draws its pages with [ndesign](https://github.com/necessary-nu/ndesign)'s Dioxus
components in the `borealium` theme, laid out as ndesign's dashboard recipe
(`design/recipes/dashboard.styx`): a title row, stat cards, and tables. The only CSS of blobby's
own is `crates/blobby-server/assets/page.css`, for the document around the components.

The components are exported into `vendor/ndesign-dioxus`, which is generated: never edit it. To
update it, run the export from an ndesign checkout at a revision that has been pushed, then
commit the result:

```sh
cd ../ndesign   # wherever ndesign is checked out
cargo run -p ndesign-cli -- export dioxus --themes borealium "$BLOBBY/vendor/ndesign-dioxus"
```

`ndesign-export.json` records the revision and command; `export --check` with the same arguments
confirms the vendored copy matches. blobby builds the package without its `dx-assets` and
`markdown` features and serves its stylesheets and fonts itself, from the binary. ndesign does
not license what it generates, so the vendored package carries blobby's own terms.

## Trying it on your own machine

`scripts/dev.sh` runs the whole server locally against throwaway PostgreSQL and Azurite
containers, with a stand-in for GitHub that approves every sign-in, so no GitHub App or Azure
account is needed. It needs Docker.

```sh
scripts/dev.sh                    # a member of the access team
BLOBBY_DEV_ADMIN=1 scripts/dev.sh # an administrator, who may also delete and manage stores
```

It picks a free port and prints the address, such as `http://127.0.0.1:63783/`, with the commands
to use it; set `BLOBBY_DEV_LISTEN=127.0.0.1:<port>` to choose the port. Open the address in Chrome
or Firefox and sign in, or in another terminal:

```sh
cargo install --path crates/blobby-cli
export BLOBBY_CONFIG_DIR="$(mktemp -d)"  # keeps this session apart from any real one
blobby login --server http://127.0.0.1:<port>
blobby upload sme ~/recordings --to trial
```

It starts with the stores `sme` and `smj`. Ctrl-C stops the server and removes the containers and
everything stored in them.

## Signing in

```sh
blobby login --server https://blobby.example.org
```

`blobby login` prints a code and a GitHub address. Open the address in a browser on any device,
enter the code, and approve blobby. The session lasts 30 days and is kept in `session.json` in
your configuration directory (`~/.config/blobby` on Linux, `~/Library/Application Support/blobby`
on macOS), or in `BLOBBY_CONFIG_DIR` when that is set. `blobby logout` ends it.

The server's GitHub App must have **Enable Device Flow** turned on in its settings.

## Uploading

```sh
blobby upload sme ~/recordings/takes --to 2026 --dry-run
blobby upload sme ~/recordings/takes --to 2026
```

This uploads every file below `takes` as `2026/takes/<path below it>`. Files and directories
whose names start with `.`, and symbolic links, are left out. Every path is worked out before
anything is sent, so a name that cannot be used in a store, or two files that would get the same
path, stop the upload before it starts. Each file's BLAKE3 hash is recorded with it.

`--dry-run` prints where each file would go and sends nothing.

Nothing stored is ever replaced. A file already stored with the same hash is skipped, so an
interrupted upload can be run again; one stored with different contents is reported. Only an
administrator can delete a file to make room for a corrected one.

## Listing and downloading

```sh
blobby ls sme takes/2026
blobby download sme takes/2026 notes.txt --to ./data
blobby download sme --to ./sme
```

`blobby ls` prints a line per file: its BLAKE3 hash (`-` when none was recorded), its size in
bytes, and its path. `blobby download` puts each file at its path in the store below `--to`, the
current directory by default. A file is moved into place only once its BLAKE3 hash matches the
one recorded when it was uploaded. Existing files are never replaced: one that matches is
skipped, so an interrupted download can be run again, and one that differs is reported.

On a terminal, uploads and downloads show a progress bar with the bytes and files done, the
speed, and the time left. `--quiet` (`-q`) on `upload`, `download`, and `rm` leaves out
everything but warnings and failures.

## Pinning a dataset with a manifest

```sh
blobby manifest sme takes/2026 --output train.manifest
git add train.manifest
blobby download --manifest train.manifest --to ./data
```

A manifest names the store, then lists each file's BLAKE3 hash, size, and path. Commit it beside
the training code to record exactly which recordings a model was trained on. Downloading by
manifest fetches exactly those files and checks each against the hash in the manifest, so files
added to the store later are left out. A manifest can only list files whose hash was recorded at
upload.

## Reading a store with other tools

`blobby token <store>` prints a link that reads the whole store until it expires, after the
server's `link_lifetime_minutes`. Anyone holding the link can read the store, so keep it out of
shell history, logs, and git.

```sh
azcopy copy "$(blobby token sme)" ./sme --recursive
rclone copy "$(blobby token sme --format rclone)" ./sme
dvc remote add sme azure://speech-sme
dvc remote modify --local sme connection_string "$(blobby token sme --format connection-string)"
```

`--format rclone` prints an rclone remote naming the store's container, and
`--format connection-string` an Azure connection string, which DVC's `azure://<container>`
remotes accept. The links only read: uploads go through `blobby upload`, which never replaces a
stored file.

## Deleting

Only members of the server's `admin_team` may delete, and every deletion is audited:

```sh
blobby rm sme takes/2026-01-07/broken.wav
```

## Managing stores

There is no list of stores to configure: every container in the storage account whose name is a
store name, 3 to 32 lowercase letters, digits and single hyphens starting with a letter, is a
store. Administrators create a store from the stores page of the web viewer, or with

```sh
blobby store create sma
```

and remove one that holds nothing, from its page or with `blobby store remove sma`. Both are
audited.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
