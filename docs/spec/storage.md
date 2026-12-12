# Azure Storage

Every store is an Azure Blob container in one storage account, and every container whose name is a store name is a store. The server holds the account key and signs short-lived links: for reading a whole container, or for writing one new file, and for itself, to list, create, and delete containers. Clients then talk to Azure directly with those links, so the server never handles file contents. The `blobby-azure` crate implements this.

## Account and Container Names

> [spec:blobby:def:storage.account+1]
> `blobby-azure` defines `Account`, a storage account's name, key, and blob endpoint; `ContainerName`; `Access`, with the variants `Read` and `Delete`; `StoreLink`, a container or blob URL carrying a signature, with its `expires_at`; and `AzureError`.

> [spec:blobby:syn:storage.container-name]
> A `ContainerName` is 3 to 63 bytes of lowercase ASCII letters, digits, and hyphens. It starts and ends with a letter or digit and contains no two hyphens in a row. `ContainerName::parse` MUST reject every other input with `AzureError::ContainerName`.

> [spec:blobby:req:storage.account+1]
> `Account::new(name, key, endpoint)` MUST return `AzureError::Account` unless `name` is 3 to 24 lowercase ASCII letters and digits, and `AzureError::Key` unless `key` is base64 that decodes to at least 32 bytes. The endpoint defaults to `https://<name>.blob.core.windows.net/`. Because every link carries its signature in its query, `Account::new` MUST return `AzureError::Endpoint` for an endpoint that is not `https`, unless it is plain `http` to a loopback address, where a local emulator such as Azurite listens.
>
> The `Debug` output of `Account` MUST NOT include the key, and that of `StoreLink` MUST NOT include the signature.

## Links

> [spec:blobby:req:storage.sas.permissions+1]
> A container link MUST grant exactly the permissions its `Access` names: `Read` grants `rl` (read and list), and `Delete` grants `d`. No container link grants `c` or `w`, so no container link can create or replace a blob. An upload link MUST grant `cw` on exactly the one blob it names: Azure accepts block uploads only with `w`, so the server issues upload links one file at a time, and only for paths where nothing is stored yet.

> [spec:blobby:req:storage.sas.signature]
> `Account::container_link(container, access, expires_at)` MUST produce a service SAS for the container at service version `2021-08-06`. Its query carries `sv`, `sr=c`, `sp`, `se`, `spr=https` when the endpoint is `https`, and `sig`. `se` is `expires_at` in UTC as `YYYY-MM-DDThh:mm:ssZ`. `sig` is the standard Base64 HMAC-SHA256, keyed by the account key, of these fields joined by newlines: `sp`, an empty start time, `se`, `/blob/<account>/<container>`, an empty identifier, an empty IP range, the protocol (`https` or empty), `sv`, `c`, an empty snapshot time, an empty encryption scope, and five empty response-header overrides.

> [spec:blobby:req:storage.sas.lifetime+1]
> `Account::container_link` and `Account::upload_link` MUST return `AzureError::Lifetime` when `expires_at` is not in the future or is more than 24 hours away.

> [spec:blobby:req:storage.sas.upload-link]
> `Account::upload_link(container, path, expires_at)` MUST produce a service SAS for the one blob at `path` (`sr=b`, `sp=cw`) at service version `2021-08-06`, whose URL is the blob's URL and whose fields are those of a container link except that the signed resource is `/blob/<account>/<container>/<path>` and the resource type is `b`.

> [spec:blobby:req:storage.sas.blob-read-link]
> `Account::blob_read_link(container, path, expires_at)` MUST produce a service SAS for the one blob at `path` that grants only `r` (`sr=b`, `sp=r`), signed as an upload link is, and MUST return `AzureError::Lifetime` when `expires_at` is not in the future or is more than 24 hours away.

> [spec:blobby:req:storage.sas.container-creation]
> `Account::container_creation_link(container)` MUST produce an account SAS for the container that lasts 15 minutes and allows only creating containers (`ss=b`, `srt=c`, `sp=c`). Its signature covers the account name, `sp`, `ss`, `srt`, an empty start time, `se`, an empty IP range, the protocol, `sv`, an empty encryption scope, and a trailing empty field, joined by newlines.

> [spec:blobby:req:storage.sas.container-listing]
> `Account::container_listing_link()` MUST produce an account SAS for the account's blob service that lasts 15 minutes and allows only listing (`ss=b`, `srt=s`, `sp=l`), signed as a container-creation link is. Its URL is the blob endpoint with `comp=list`.

> [spec:blobby:req:storage.sas.container-deletion]
> `Account::container_deletion_link(container)` MUST produce an account SAS for the container that lasts 15 minutes and allows only deleting (`ss=b`, `srt=c`, `sp=d`), signed as a container-creation link is.

## Blob Calls

> [spec:blobby:def:storage.blobs+1]
> `Blobs` makes Blob service calls through signed links: `list`, `properties`, `upload_file`, `download`, and `delete` through container links, and `containers`, `create_container`, and `delete_container` through account links. `BlobInfo` describes a stored blob: its `name`, `size`, and the `blake3` hash from its metadata, if any. `BlobError` reports failures, including `Exists`, `HashMismatch`, and `TooLarge`; no `BlobError` includes a link's URL, whose query holds its signature.

> [spec:blobby:req:storage.blobs.addressing]
> A blob's URL MUST be the container link's URL with one more path segment per segment of the `BlobPath`, each percent-encoded, keeping the link's query. Every request MUST send `x-ms-version: 2021-08-06`.

> [spec:blobby:req:storage.blobs.list]
> `Blobs::list(link, prefix)` MUST list every blob whose name starts with `prefix`, asking with `include=metadata` and following `NextMarker` until there is none, and MUST return each blob's name, size, and `blake3` metadata. Metadata that is not a valid `Blake3Hash` counts as absent.

> [spec:blobby:req:storage.blobs.list-level]
> `Blobs::list_level(link, prefix, marker)` MUST list one page of what lies directly below `prefix`, asking with `delimiter=/` and `include=metadata`, starting at `marker` when there is one. It MUST return the page's blobs as `list` does, the deeper prefixes, each ending in `/`, and the page's `NextMarker`, if there is one.

> [spec:blobby:req:storage.blobs.upload+1]
> `Blobs::upload_file(upload_link, path, file)` MUST read the file once, sending a file of at most one block, 8 MiB by default, in one Put Blob request, and a larger file as blocks of that size, with at most 4 in flight, whose IDs all have the same length, committed with one Put Block List request. It MUST compute the BLAKE3 hash of the bytes it sends and answer it, so the hash it records is always that of what was stored. The request that creates the blob MUST carry `If-None-Match: *`, that hash as `x-ms-meta-blake3`, and a content type chosen from the path's extension. When a blob already has that path, the upload MUST fail with `BlobError::Exists` and leave the blob as it was. A file needing more than 50,000 blocks MUST fail with `BlobError::TooLarge` before anything is sent.

> [spec:blobby:req:storage.blobs.upload-renewal]
> `Blobs::upload_file` MUST take its upload link from an `UploadLink`, asking it for the link before each request it makes, so a caller can replace a link that is running out in the middle of a file. A `Url` is an `UploadLink` that always answers itself. When the `UploadLink` answers an error, the upload MUST stop with that error; `BlobError::Link` carries a failure to get a link.

> [spec:blobby:req:storage.blobs.progress+1]
> `Blobs::with_progress(progress)` MUST make `upload_file` call `progress` with the size of each piece of a request body, at most 64 KiB, as it is sent, and make `download` call it with the size of each piece of the body as it arrives, so progress moves steadily however large a block or file is. A body sent in pieces MUST still carry its `Content-Length`.

> [spec:blobby:req:storage.blobs.content-type]
> The content type MUST be `audio/wav` for `.wav`, `audio/flac` for `.flac`, `audio/mpeg` for `.mp3`, `audio/ogg` for `.ogg` and `.opus`, `audio/mp4` for `.m4a`, `text/plain; charset=utf-8` for `.txt`, `application/json` for `.json`, and `application/octet-stream` otherwise, comparing extensions without regard to case.

> [spec:blobby:req:storage.blobs.download]
> `Blobs::download(link, path, sink)` MUST stream the blob into `sink` while computing its BLAKE3 hash, and MUST return `BlobError::HashMismatch` when the blob's `blake3` metadata differs from the hash of what arrived. It returns the size and hash, and whether metadata confirmed the hash.

> [spec:blobby:req:storage.blobs.delete]
> `Blobs::delete(link, path)` MUST delete the blob and return `true`, or return `false` when there was no such blob.

> [spec:blobby:req:storage.blobs.containers]
> `Blobs::containers(listing_link)` MUST list every container in the account, following `NextMarker` until there is none, and return their names.

> [spec:blobby:req:storage.blobs.create-container]
> `Blobs::create_container(creation_link)` MUST create the container and return `true`, or return `false` when it already exists.

> [spec:blobby:req:storage.blobs.delete-container]
> `Blobs::delete_container(deletion_link)` MUST delete the container and return `true`, or return `false` when there is no such container.
