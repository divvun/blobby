# CLI

`blobby` is the command people and scripts use to sign in, find their stores, and move files in and out of them. It talks to the server for sessions and links, and to Azure directly for file contents.

## Command

> [spec:blobby:def:cli]
> The `blobby` binary takes a subcommand. Every subcommand accepts `--server <url>`, also read from `BLOBBY_SERVER`. The CLI keeps one session, in `session.json` in the directory `BLOBBY_CONFIG_DIR` names, or else in `blobby` within the platform's configuration directory. Errors are printed to standard error and end the process with a non-zero status.

> [spec:blobby:req:cli.server]
> `blobby login` MUST talk to the server `--server` names, or else the stored session's server. Other subcommands MUST talk to the stored session's server, and MUST refuse a `--server` that names a different one. The CLI MUST refuse a server URL that `is_public_url` rejects.

## Signing in

> [spec:blobby:req:cli.login.device]
> `blobby login` MUST read the server's `ServerInfo`, then run GitHub's device flow against its `github_url` with its `github_client_id`. It requests `<github_url>login/device/code`, prints the `user_code` and `verification_uri` for the person to open, and polls `<github_url>login/oauth/access_token` with `grant_type=urn:ietf:params:oauth:grant-type:device_code`. It MUST wait the given `interval` between polls (5 seconds when GitHub gives none), MUST keep polling on `authorization_pending`, and MUST wait longer on `slow_down`: the new `interval` GitHub gives, or 5 seconds more. It MUST stop with an error on `expired_token`, on `access_denied`, on any other error, and when the code's `expires_in` has passed. It MUST refuse a reply whose `expires_in` is not 1 to 3600 seconds or whose `interval` is not 1 to 300 seconds.

> [spec:blobby:req:cli.login.exchange]
> `blobby login` MUST exchange the GitHub token at `POST api/v1/session` and store the resulting session. It MUST NOT print, log, or store the GitHub token.

> [spec:blobby:req:cli.session.file]
> The session file MUST hold the server URL, the session `token`, the GitHub `login`, and `expires_at` as JSON. On Unix the CLI MUST create the configuration directory with mode `0700` and the file with mode `0600`. It MUST write a new file beside the old one and rename it into place, so a reader never sees half a session. A subcommand that needs a session MUST refuse to run, telling the person to run `blobby login`, when there is no session file or its session has expired. The `Debug` output of a stored session MUST NOT include its token.

> [spec:blobby:req:cli.logout]
> `blobby logout` MUST end the session at `DELETE api/v1/session`, then remove the session file. It MUST remove the file as well when the server answers `Unauthorized`, since the session has already ended, and when the server cannot be reached, saying that the session stays valid on the server until it expires.

## Stores

> [spec:blobby:req:cli.store.create]
> `blobby store create <name>` MUST refuse a name that `StoreName::parse` rejects before asking the server, then create the store at `POST api/v1/stores` and say on standard error that it was created.

> [spec:blobby:req:cli.store.remove]
> `blobby store remove <name>` MUST remove the store at `DELETE api/v1/stores/<name>` and say on standard error that it was removed. When the server answers `Conflict`, it MUST say that the store still holds files, which must be deleted first.

## Store links

> [spec:blobby:req:cli.token]
> `blobby token <store>` MUST ask the server for a read link to the store at `POST api/v1/stores/<store>/links` and print it alone on one line of standard output, which carries nothing else, and say when it expires on standard error. `--format` chooses the form: `url`, the default, is the signed container URL, as azcopy takes it; `rclone` is an rclone remote, `:azureblob,sas_url='<url>':<container>`; and `connection-string` is `BlobEndpoint=<the URL without its container and query>;SharedAccessSignature=<the URL's query>`, as DVC's `connection_string` takes it.

## Deleting

> [spec:blobby:req:cli.rm]
> `blobby rm <store> <path>...` MUST delete each path, in the order given, through `DELETE api/v1/stores/<store>/files/<path>`, naming each deleted path on standard error. It MUST refuse to start when any path is not a valid `BlobPath`, and MUST stop at the first path the server refuses, naming that path.

## Moving files

> [spec:blobby:req:cli.read-link]
> The subcommands that read files MUST read through a read link the server gives them at `POST api/v1/stores/<store>/links`, and MUST ask for a new one before a request when the one they hold has less than a minute left. They MUST NOT print a link.

> [spec:blobby:req:cli.download]
> `blobby download <store> [<path>...] [--to <dir>]` MUST download each file at a named path and every file below it, or the whole store when no path is named, to `<dir>/<blob path>`, `<dir>` being the current directory by default. It MUST fail without downloading anything when a named path holds nothing. Each file MUST be written to a temporary file in its destination's directory and moved into place only when its BLAKE3 hash agrees with the `blake3` the listing gave, and without replacing anything that appeared there meanwhile; a file that fails is removed. A file the listing gave no hash MUST be downloaded with a warning that it could not be checked. A destination that already exists MUST be left alone: skipped when its hash agrees with the listing, and reported as a conflict otherwise. A stored name that is not a valid `BlobPath` MUST be reported and skipped. It MUST say on standard error what it downloaded, skipped, and could not download, and fail when any file could not be downloaded.

> [spec:blobby:req:cli.ls]
> `blobby ls <store> [<path>...]` MUST print on standard output one line for each file at or below each named path, or in the whole store when none is named, in path order: its BLAKE3 hash, or `-` when none is recorded, one space, its size in bytes, one space, and its path. A stored name that is not a valid `BlobPath` MUST be printed quoted, with its special characters escaped, so it cannot break the line. It MUST fail, printing nothing, when a named path holds nothing.

> [spec:blobby:req:cli.upload.plan]
> `blobby upload <store> <local>... [--to <folder>]` MUST upload each named file, and every file below each named directory, to the path `<folder>/<name>/<path below it>`, without `<folder>/` when `--to` is not given: `<name>` is the last component of the local path, once it is made absolute and its links are followed, and the rest is built as `BlobPath::from_local` builds it. Below a named directory it MUST skip files and directories whose names start with `.`, symbolic links, and everything else that is not a regular file or directory, naming each one it skips. It MUST work out every path before uploading anything, and MUST fail without uploading anything when a named path cannot be read, when a path is not a valid `BlobPath`, or when two files would get the same path.

> [spec:blobby:req:cli.upload.send+1]
> For each file `blobby upload` MUST ask for an upload link at `POST api/v1/stores/<store>/uploads` and upload through it with `Blobs::upload_file`, which records the hash of what it sends. When the server answers `Conflict`, or the upload finds the path taken, the file MUST be skipped as already uploaded when the stored file's `blake3` equals the hash of the local file, and reported as a conflict otherwise; nothing stored is ever replaced. It MUST stop when the server answers `Unauthorized`, `Forbidden`, or `NotFound`, which no other file would escape. It MUST say on standard error what it uploaded, skipped, and could not upload, and fail when any file could not be uploaded.

## Manifests

> [spec:blobby:req:cli.manifest.write]
> `blobby manifest <store> [<path>...] [--output <file>]` MUST write the manifest of every file at or below each named path, or of the whole store when none is named, as `Manifest::to_text` writes it, on standard output or in `<file>`. It MUST fail, writing nothing, when a named path holds nothing, and when a file has no recorded BLAKE3 hash or a name that is not a valid `BlobPath`, naming that file. It MUST write `<file>` to a temporary file in its directory and rename it into place, so the file is never half written.

> [spec:blobby:req:cli.manifest.download]
> `blobby download --manifest <file> [--to <dir>]` MUST download exactly the files the manifest lists, from the store it names, as `blobby download` downloads files, except that each file's BLAKE3 hash MUST agree with the manifest's, and a destination that already exists is skipped only when it agrees with the manifest. It MUST refuse, downloading nothing, a manifest that `Manifest::parse` rejects, and MUST NOT accept a store or paths beside `--manifest`.

> [spec:blobby:req:cli.upload.renew]
> `blobby upload` MUST ask the server for a new upload link for the same path before a request when the link it holds has less than a minute left, so a file whose upload outlasts one link still completes. When the server then answers `Conflict`, the path was taken meanwhile, and the file MUST be treated as `cli.upload.send` treats a path found taken.

## Reporting

> [spec:blobby:req:cli.progress+2]
> When standard error is a terminal that can draw one, which `TERM` names as something other than `dumb`, and `--quiet` is not given, `blobby upload` and `blobby download` MUST show a progress bar there: the bytes moved out of the total, the speed, the time left, and the files finished out of the total. The bar MUST NOT be drawn before those totals are known. It MUST move as bytes are sent or arrive, MUST count a file found already in place as done, MUST keep below the lines they print, and MUST be removed when they finish or stop. Otherwise they MUST print their lines only.

> [spec:blobby:req:cli.quiet]
> `blobby upload`, `blobby download`, and `blobby rm` MUST accept `--quiet` (`-q`), which leaves out the progress bar, the lines saying a file was moved, skipped, or deleted, and the closing summary, and keeps every warning and failure.

> [spec:blobby:req:cli.upload.dry-run]
> `blobby upload --dry-run` MUST work out every path as an upload does, refusing what an upload refuses, then print on standard output one line per file, `<local path> -> <blob path>`, and on standard error how many files and bytes it would upload. It MUST NOT contact the server or storage, so it needs no session.
