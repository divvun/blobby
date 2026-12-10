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

## Store links

> [spec:blobby:req:cli.token]
> `blobby token <store>` MUST ask the server for a read link to the store at `POST api/v1/stores/<store>/links` and print it alone on one line of standard output, which carries nothing else, and say when it expires on standard error. `--format` chooses the form: `url`, the default, is the signed container URL, as azcopy takes it; `rclone` is an rclone remote, `:azureblob,sas_url='<url>':<container>`; and `connection-string` is `BlobEndpoint=<the URL without its container and query>;SharedAccessSignature=<the URL's query>`, as DVC's `connection_string` takes it.

## Deleting

> [spec:blobby:req:cli.rm]
> `blobby rm <store> <path>...` MUST delete each path, in the order given, through `DELETE api/v1/stores/<store>/files/<path>`, naming each deleted path on standard error. It MUST refuse to start when any path is not a valid `BlobPath`, and MUST stop at the first path the server refuses, naming that path.
