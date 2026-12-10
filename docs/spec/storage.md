# Azure Storage

Every store is an Azure Blob container in one storage account. The server holds the account key and signs short-lived links for one container at a time; clients then talk to Azure directly with those links, so the server never handles file contents. The `blobby-azure` crate implements this.

## Account and Container Names

> [spec:blobby:def:storage.account]
> `blobby-azure` defines `Account`, a storage account's name, key, and blob endpoint; `ContainerName`; `Access`, with the variants `Read`, `Upload`, and `Delete`; `StoreLink`, a container URL carrying a signature, with its `expires_at`; and `AzureError`.

> [spec:blobby:syn:storage.container-name]
> A `ContainerName` is 3 to 63 bytes of lowercase ASCII letters, digits, and hyphens. It starts and ends with a letter or digit and contains no two hyphens in a row. `ContainerName::parse` MUST reject every other input with `AzureError::ContainerName`.

> [spec:blobby:req:storage.account]
> `Account::new(name, key, endpoint)` MUST return `AzureError::Account` unless `name` is 3 to 24 lowercase ASCII letters and digits, and `AzureError::Key` unless `key` is base64 that decodes to at least 32 bytes. The endpoint defaults to `https://<name>.blob.core.windows.net/`. Because every link carries its signature in its query, `Account::new` MUST return `AzureError::Endpoint` for an endpoint that is not `https`, unless it is plain `http` to a loopback address, where a local emulator such as Azurite listens.
>
> The `Debug` output of `Account` MUST NOT include the key, and that of `StoreLink` MUST NOT include the signature.

## Links

> [spec:blobby:req:storage.sas.permissions]
> A link MUST grant exactly the permissions its `Access` names: `Read` grants `rl` (read and list), `Upload` grants `rcl` (read, create, and list), and `Delete` grants `d`. No link may grant `w`, so nothing can overwrite a blob through a link, and only `Delete` links can delete.

> [spec:blobby:req:storage.sas.signature]
> `Account::container_link(container, access, expires_at)` MUST produce a service SAS for the container at service version `2021-08-06`. Its query carries `sv`, `sr=c`, `sp`, `se`, `spr=https` when the endpoint is `https`, and `sig`. `se` is `expires_at` in UTC as `YYYY-MM-DDThh:mm:ssZ`. `sig` is the standard Base64 HMAC-SHA256, keyed by the account key, of these fields joined by newlines: `sp`, an empty start time, `se`, `/blob/<account>/<container>`, an empty identifier, an empty IP range, the protocol (`https` or empty), `sv`, `c`, an empty snapshot time, an empty encryption scope, and five empty response-header overrides.

> [spec:blobby:req:storage.sas.lifetime]
> `Account::container_link` MUST return `AzureError::Lifetime` when `expires_at` is not in the future or is more than 24 hours away.

> [spec:blobby:req:storage.sas.container-creation]
> `Account::container_creation_link(container)` MUST produce an account SAS for the container that lasts 15 minutes and allows only creating containers (`ss=b`, `srt=c`, `sp=c`). Its signature covers the account name, `sp`, `ss`, `srt`, an empty start time, `se`, an empty IP range, the protocol, `sv`, an empty encryption scope, and a trailing empty field, joined by newlines.
