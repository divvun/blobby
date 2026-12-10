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
