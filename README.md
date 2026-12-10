# blobby

Storage for speech data. Each language has its own store in Azure Blob Storage. People sign in
with GitHub, and membership of a GitHub team decides which stores they can read and upload to.
Files are never overwritten: uploads can only create new files, and only admins can delete.

Clients talk to Azure directly through short-lived links the server signs, so the server never
handles the audio itself, and tools such as azcopy, rclone, and DVC work with the same links.

## Crates

| Crate | Purpose |
| --- | --- |
| [`blobby-core`](crates/blobby-core) | Store names, blob paths, manifests, and the API types the server and CLI share |
| [`blobby-azure`](crates/blobby-azure) | Signed container links and blob calls against Azure Blob Storage |
| [`blobby-server`](crates/blobby-server) | The server: GitHub login, team permissions, and link signing; see [`blobby.example.styx`](blobby.example.styx) for its configuration |
| [`blobby-cli`](crates/blobby-cli) | The `blobby` command people and scripts use |

## Signing in

```sh
blobby login --server https://blobby.example.org
```

`blobby login` prints a code and a GitHub address. Open the address in a browser on any device,
enter the code, and approve blobby. The session lasts 30 days and is kept in `session.json` in
your configuration directory (`~/.config/blobby` on Linux, `~/Library/Application Support/blobby`
on macOS), or in `BLOBBY_CONFIG_DIR` when that is set. `blobby logout` ends it.

The server's GitHub App must have **Enable Device Flow** turned on in its settings.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
