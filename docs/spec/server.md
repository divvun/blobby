# Server

`blobby-server` signs store links for people who prove, through GitHub, that they may use a store. This document covers its configuration; login, permissions, and the HTTP API follow.

## Configuration

> [spec:blobby:def:config]
> `Config` is the server's configuration, read from a Styx file by `Config::load(path)`. It holds the address to `listen` on, the `public_url` clients reach the server at, the `link_lifetime_minutes`, an `azure` section (`account`, `key_file`, optional `endpoint`), a `github` section (`client_id`, `client_secret_file`, `private_key_file`, `installation_id`, `org`, `admin_team`), a `database_url_file`, and the list of `stores`, each with a `name`, a `container`, and the GitHub `team` whose members may use it. Errors are `ConfigError`, naming the field at fault.

> [spec:blobby:req:config.secrets]
> The storage key, the GitHub client secret, the GitHub App private key, and the database URL MUST be read from the files the configuration names, never from the configuration itself, with one trailing newline removed. `Config::load` MUST return `ConfigError::Secret` naming the field when a file cannot be read or is empty. The `Debug` output of `Config` MUST NOT include any of these secrets.

> [spec:blobby:req:config.validation]
> `Config::load` MUST return `ConfigError::Invalid` naming the field when:
> - a store `name` is not a `StoreName`, a `container` is not a `ContainerName`, or two stores share a name or a container;
> - there are no stores;
> - `org`, `admin_team`, or a store's `team` is not 1 to 100 bytes of ASCII letters, digits, `-`, `_`, or `.`;
> - `link_lifetime_minutes` is outside 1 to 1,440;
> - `public_url` is not `https`, unless it is plain `http` to a loopback address;
> - the `azure` section does not make a valid `Account`;
> - `installation_id` is 0 or `client_id` is empty.

## Permissions

> [spec:blobby:def:access.permissions]
> `Permissions` says whether someone may `read`, `upload`, and `delete` in a store. `TeamPermissions<M>` decides permissions from GitHub team membership, asked through a `MembershipSource` (`M`), which trapezia's `GitHubApp` implements. `PermissionError::Unavailable` reports that membership could not be checked.

> [spec:blobby:req:access.rules]
> A member of the configured `admin_team` MUST get `read`, `upload`, and `delete` in every configured store. A member of a store's `team` MUST get `read` and `upload` in that store, and no `delete`. Everyone else MUST get nothing, and nobody gets anything in a store that is not configured. Only an active membership counts; a pending invitation grants nothing.

> [spec:blobby:req:access.cache]
> `TeamPermissions` MUST cache each answer about one login's membership of one team for 60 seconds, so removing someone from a team takes effect within a minute without asking GitHub on every request. When GitHub cannot be asked, the check MUST fail with `PermissionError::Unavailable`, and that failure MUST NOT be cached or treated as "not a member".

## Login

> [spec:blobby:def:login]
> `Login<V, M>` signs people in. It verifies GitHub tokens through a `TokenVerifier` (`V`), which trapezia's `GitHubOAuth` implements, and checks permissions through `TeamPermissions<M>`. Users, their GitHub identities, and sessions live in PostgreSQL through trapezia's `PgUsers`, `PgGitHubIdentities`, and `PgSessions`. A session's `SessionData` holds the `user_id`, the `github_user_id`, and the GitHub `login`. Errors are `LoginError`: `InvalidToken`, `NoStores`, `UsernameTaken`, and `Unavailable`.

> [spec:blobby:req:login.exchange]
> `Login::exchange(github_token)` MUST:
> 1. verify the token with GitHub, returning `LoginError::InvalidToken` for a token GitHub does not vouch for as issued to this app;
> 2. return `LoginError::NoStores`, before creating any user or session, when the GitHub user may not read any store;
> 3. find the user linked to the GitHub account's numeric id and record the login, or else provision a new user linked to it, returning `LoginError::UsernameTaken` when the login is already another user's name;
> 4. create a session lasting 30 days and return it as a `SessionResponse` whose `token` is trapezia's `SessionToken` form of the session id.
>
> The GitHub token MUST NOT be stored. A database or GitHub failure MUST return `LoginError::Unavailable`.

> [spec:blobby:req:login.logout]
> `Login::logout(session_id)` MUST expire the session, so its token stops working at once.

## HTTP API

> [spec:blobby:def:http]
> `api::routes(state)` is the server's Poem endpoint, serving the URLs `blobby_core::api::Endpoints` builds. `AppState<V, M>` holds what the routes use: the `Login`, the `TeamPermissions`, the session store, the storage `Account` and `Blobs`, the stores, the link lifetime, the `Audit`, and the `ServerInfo`. Errors are `ApiError` JSON: `BadRequest` with status 400, `Unauthorized` 401, `Forbidden` 403, `NotFound` 404, `Conflict` 409, and `Unavailable` 503.

> [spec:blobby:req:http.auth]
> Every route except `GET api/v1/info` and `POST api/v1/session` MUST require a session, presented as `Authorization: Bearer trapezia_session.v1.<id>`, and MUST answer `Unauthorized` without one.

> [spec:blobby:req:http.session]
> `POST api/v1/session` MUST exchange the `SessionRequest`'s GitHub token through `Login::exchange`, answering the `SessionResponse`, or `Unauthorized` for `InvalidToken`, `Forbidden` for `NoStores`, `Conflict` for `UsernameTaken`, and `Unavailable` for `Unavailable`. `DELETE api/v1/session` MUST end the session that made the request and answer 204.

> [spec:blobby:req:http.stores]
> `GET api/v1/stores` MUST answer the stores the caller may read, with what they may do in each.

> [spec:blobby:req:http.links]
> `POST api/v1/stores/<store>/links` MUST answer `NotFound` for a store that is not configured and `Forbidden` when the caller may not read it. Otherwise it MUST answer a read link for the store's container that lasts the configured link lifetime.

> [spec:blobby:req:http.uploads]
> `POST api/v1/stores/<store>/uploads` MUST answer `NotFound` for a store that is not configured, `Forbidden` when the caller may not upload to it, and `Conflict` when something is already stored at the requested path. Otherwise it MUST answer an upload link for that one path, lasting the configured link lifetime.

> [spec:blobby:req:http.delete]
> `DELETE api/v1/stores/<store>/files/<path>` MUST answer `NotFound` for a store that is not configured, `Forbidden` when the caller may not delete in the store, `BadRequest` for a path `BlobPath::parse` refuses, and `NotFound` when nothing is stored at the path. Otherwise it MUST write the audit row, then delete the blob through a delete link the server signs for itself, and answer 204. No link that grants deletion ever leaves the server.

> [spec:blobby:req:http.audit]
> Before answering with a link, a session, or a deletion, the server MUST write an audit row to PostgreSQL recording when, the user, the GitHub login, the action (`login`, `read_link`, `upload_link`, or `delete`), the store, and the path where there is one. When the row cannot be written, the request MUST fail with `Unavailable` and return no link.

## Startup

> [spec:blobby:req:startup.database]
> The server MUST connect to PostgreSQL over TLS 1.3 with trapezia's hybrid post-quantum connector, verifying the server's certificate against Mozilla's roots, unless the database URL sets `sslmode=disable`. It MUST treat `sslmode=prefer`, the default, as `require`, so a connection never falls back to plaintext.

> [spec:blobby:req:startup.containers]
> At startup the server MUST create, through a container-creation link, each configured store's container that does not exist yet, and MUST refuse to start when one can neither be created nor be found to exist.
