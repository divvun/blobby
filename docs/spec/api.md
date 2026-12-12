# API

The server and the CLI speak JSON over HTTPS. `blobby_core::api` defines every request and response, and the URL of every endpoint, so the two cannot disagree.

> [spec:blobby:def:api+2]
> `blobby_core::api` defines:
> - `ServerInfo`: the GitHub App's `github_client_id` and the `github_url` to run GitHub's device flow against;
> - `SessionRequest`: a `github_token` the client obtained through the device flow;
> - `SessionResponse`: the session `token`, the GitHub `login`, and `expires_at`;
> - `StoreAccess` (`store`, and whether the caller may `read`, `upload`, and `delete`) and `StoreList` (`stores`, and whether the caller is an `admin`, who may create and remove stores);
> - `CreateStoreRequest` (`store`), asking to create a store;
> - `LinkResponse` (`url`, `expires_at`), a signed link to read a store or to upload one file;
> - `UploadRequest` (`path`), asking to upload one file;
> - `ApiError` (`code`, `message`) and `ErrorCode` (`BadRequest`, `Unauthorized`, `Forbidden`, `NotFound`, `Conflict`, `Unavailable`);
> - `Endpoints`, which builds each endpoint's URL from the server's base URL.
>
> All of them serialize as JSON objects with `snake_case` field names and `snake_case` enum values, and timestamps as RFC 3339 strings.

> [spec:blobby:req:api.endpoints+2]
> `Endpoints` MUST build these URLs below the server's base URL: `api/v1/info`; `api/v1/session`; `api/v1/stores`; `api/v1/stores/<store>`; `api/v1/stores/<store>/links`; `api/v1/stores/<store>/uploads`; and `api/v1/stores/<store>/files/<path>`, where each segment of the blob path is its own percent-encoded URL segment.

> [spec:blobby:req:api.names]
> `StoreName` and `BlobPath` MUST serialize as strings and MUST deserialize only from strings that `StoreName::parse` and `BlobPath::parse` accept, so a malformed name cannot enter through a request or response.

> [spec:blobby:req:api.redaction]
> The `Debug` output of `SessionRequest`, `SessionResponse`, and `LinkResponse` MUST NOT include the GitHub token, the session token, or a link's query, which holds its signature.

> [spec:blobby:req:api.public-url]
> `blobby_core::api::is_public_url(url)` MUST accept an `https` URL with a host, and a plain `http` URL only when its host is `localhost` or a loopback address. The server's `public_url` and the server URL the CLI talks to MUST both pass it, so session tokens and links never cross a network in plaintext.
