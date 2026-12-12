# Server

`blobby-server` signs store links for people who prove, through GitHub, that they may use the stores. Every container in the storage account whose name is a store name is a store, and two GitHub teams decide who may do what in all of them. This document covers its configuration; permissions, the stores, login, and the HTTP API follow.

## Configuration

> [spec:blobby:def:config+1]
> `Config` is the server's configuration, read from a Styx file by `Config::load(path)`. It holds the address to `listen` on, the `public_url` clients reach the server at, the `link_lifetime_minutes`, an `azure` section (`account`, `key_file`, optional `endpoint`), a `github` section (`client_id`, `client_secret_file`, `private_key_file`, `installation_id`, `org`, the `access_team` whose members read and upload, and the `admin_team` whose members also delete and manage stores), and a `database_url_file`. Errors are `ConfigError`, naming the field at fault.

> [spec:blobby:req:config.secrets]
> The storage key, the GitHub client secret, the GitHub App private key, and the database URL MUST be read from the files the configuration names, never from the configuration itself, with one trailing newline removed. `Config::load` MUST return `ConfigError::Secret` naming the field when a file cannot be read or is empty. The `Debug` output of `Config` MUST NOT include any of these secrets.

> [spec:blobby:req:config.validation+1]
> `Config::load` MUST return `ConfigError::Invalid` naming the field when:
> - `org`, `access_team`, or `admin_team` is not 1 to 100 bytes of ASCII letters, digits, `-`, `_`, or `.`;
> - `link_lifetime_minutes` is outside 1 to 1,440;
> - `public_url` is not `https`, unless it is plain `http` to a loopback address;
> - the `azure` section does not make a valid `Account`;
> - `installation_id` is 0 or `client_id` is empty.

## Permissions

> [spec:blobby:def:access.permissions+1]
> `Permissions` says whether someone may `read`, `upload`, and `delete` in the stores, and whether they are an `admin`, who may create and remove stores. `TeamPermissions<M>` decides permissions from GitHub team membership, asked through a `MembershipSource` (`M`), which trapezia's `GitHubApp` implements. `PermissionError::Unavailable` reports that membership could not be checked.

> [spec:blobby:req:access.rules+1]
> A member of the configured `admin_team` MUST get `read`, `upload`, and `delete` in every store, and be an `admin`. A member of the `access_team` who is not one MUST get `read` and `upload` in every store, no `delete`, and not be an `admin`. Everyone else MUST get nothing. Only an active membership counts; a pending invitation grants nothing.

> [spec:blobby:req:access.cache]
> `TeamPermissions` MUST cache each answer about one login's membership of one team for 60 seconds, so removing someone from a team takes effect within a minute without asking GitHub on every request. When GitHub cannot be asked, the check MUST fail with `PermissionError::Unavailable`, and that failure MUST NOT be cached or treated as "not a member".

## Stores

> [spec:blobby:def:stores]
> `Stores` is the server's list of the stores: the containers in the storage account whose names `StoreName::parse` accepts, listed through a container-listing link. A container with any other name, such as `$logs`, is not a store.

> [spec:blobby:req:stores.listing]
> `Stores` MUST reuse a listing for at most 60 seconds, and MUST list again after the server creates or removes a store, so a store made elsewhere appears within a minute and one made here at once. When the account cannot be listed, the request that needed the list MUST fail with `Unavailable`.

## Login

> [spec:blobby:def:login+1]
> `Login<V, M>` signs people in. It verifies GitHub tokens through a `TokenVerifier` (`V`), which trapezia's `GitHubOAuth` implements, and checks permissions through `TeamPermissions<M>`. Users, their GitHub identities, and sessions live in PostgreSQL through trapezia's `PgUsers`, `PgGitHubIdentities`, and `PgSessions`. A session's `SessionData` holds the `user_id`, the `github_user_id`, and the GitHub `login`. Errors are `LoginError`: `InvalidToken`, `NoAccess`, `UsernameTaken`, and `Unavailable`.

> [spec:blobby:req:login.exchange+1]
> `Login::exchange(github_token)` MUST:
> 1. verify the token with GitHub, returning `LoginError::InvalidToken` for a token GitHub does not vouch for as issued to this app;
> 2. return `LoginError::NoAccess`, before creating any user or session, when the GitHub user is in neither the access team nor the admin team, so an admin can sign in before there is any store;
> 3. find the user linked to the GitHub account's numeric id and record the login, or else provision a new user linked to it, returning `LoginError::UsernameTaken` when the login is already another user's name;
> 4. create a session lasting 30 days and return it as a `SessionResponse` whose `token` is trapezia's `SessionToken` form of the session id.
>
> The GitHub token MUST NOT be stored. A database or GitHub failure MUST return `LoginError::Unavailable`.

> [spec:blobby:req:login.logout]
> `Login::logout(session_id)` MUST expire the session, so its token stops working at once.

## HTTP API

> [spec:blobby:def:http+1]
> `api::routes(state)` is the server's Poem endpoint, serving the URLs `blobby_core::api::Endpoints` builds. `AppState<V, M>` holds what the routes use: the `Login`, the `TeamPermissions`, the session store, the storage `Account` and `Blobs`, the `Stores`, the link lifetime, the `Audit`, and the `ServerInfo`. Errors are `ApiError` JSON: `BadRequest` with status 400, `Unauthorized` 401, `Forbidden` 403, `NotFound` 404, `Conflict` 409, and `Unavailable` 503.

> [spec:blobby:req:http.auth]
> Every route except `GET api/v1/info` and `POST api/v1/session` MUST require a session, presented as `Authorization: Bearer trapezia_session.v1.<id>`, and MUST answer `Unauthorized` without one.

> [spec:blobby:req:http.session+1]
> `POST api/v1/session` MUST exchange the `SessionRequest`'s GitHub token through `Login::exchange`, answering the `SessionResponse`, or `Unauthorized` for `InvalidToken`, `Forbidden` for `NoAccess`, `Conflict` for `UsernameTaken`, and `Unavailable` for `Unavailable`. `DELETE api/v1/session` MUST end the session that made the request and answer 204.

> [spec:blobby:req:http.stores+1]
> `GET api/v1/stores` MUST answer the stores the caller may read, with what they may do in each, and whether the caller is an admin.

> [spec:blobby:req:http.stores.create]
> `POST api/v1/stores` MUST answer `Forbidden` to a caller who is not an admin, `BadRequest` for a `CreateStoreRequest` whose `store` is not a `StoreName`, and `Conflict` when a container of that name already exists. Otherwise it MUST write a `create_store` audit row naming the store, create its container through a container-creation link, and answer 201 with the caller's `StoreAccess` for it.

> [spec:blobby:req:http.stores.remove]
> `DELETE api/v1/stores/<store>` MUST answer `Forbidden` to a caller who is not an admin, `NotFound` for a store that does not exist, and `Conflict` while the store holds any file. Otherwise it MUST write a `remove_store` audit row naming the store, delete its container through a container-deletion link the server signs for itself, and answer 204.

> [spec:blobby:req:http.links+1]
> `POST api/v1/stores/<store>/links` MUST answer `NotFound` for a store that does not exist and `Forbidden` when the caller may not read it. Otherwise it MUST answer a read link for the store's container that lasts the configured link lifetime.

> [spec:blobby:req:http.uploads+1]
> `POST api/v1/stores/<store>/uploads` MUST answer `NotFound` for a store that does not exist, `Forbidden` when the caller may not upload to it, and `Conflict` when something is already stored at the requested path. Otherwise it MUST answer an upload link for that one path, lasting the configured link lifetime.

> [spec:blobby:req:http.delete+1]
> `DELETE api/v1/stores/<store>/files/<path>` MUST answer `NotFound` for a store that does not exist, `Forbidden` when the caller may not delete in the store, `BadRequest` for a path `BlobPath::parse` refuses, and `NotFound` when nothing is stored at the path. Otherwise it MUST write the audit row, then delete the blob through a delete link the server signs for itself, and answer 204. No link that grants deletion ever leaves the server.

> [spec:blobby:req:http.audit+1]
> Before answering with a link, a session, or a deletion, and before creating or removing a store, the server MUST write an audit row to PostgreSQL recording when, the user, the GitHub login, the action (`login`, `read_link`, `upload_link`, `delete`, `create_store`, or `remove_store`), the store, and the path where there is one. When the row cannot be written, the request MUST fail with `Unavailable`, return no link, and change no store.

## Startup

> [spec:blobby:req:startup.database]
> The server MUST connect to PostgreSQL over TLS 1.3 with trapezia's hybrid post-quantum connector, verifying the server's certificate against Mozilla's roots, unless the database URL sets `sslmode=disable`. It MUST treat `sslmode=prefer`, the default, as `require`, so a connection never falls back to plaintext.
