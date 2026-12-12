# Deploying blobby

The Kustomize manifests for `blobby-server` at <https://data.giellalt.org>, in
the Divvun k0s cluster, and the steps only the operator can take to bring it
up. Argo CD renders this directory through the `blobby` Application in
divvun/k8s-config; divvun-actions builds `ghcr.io/divvun/blobby:sha-<commit>`
on every push to `main` and pins that Application to the digest its push
reported.

| File | What |
| --- | --- |
| `blobby.styx` | The server's configuration, mounted at `/etc/blobby` |
| `deployment.yaml` | The server: one replica on a primary node |
| `service.yaml` | Its Service |
| `ingressroute.yaml` | The Traefik route for data.giellalt.org, through CrowdSec's bans |
| `secrets/` | The SOPS-encrypted Secrets, and the KSOPS generator for them |

Its database is `blobby` on k8s-config's shared cluster `postgres-db`
(PostgreSQL 19), owned by the role `blobby`, which the server connects as.
The files are in the Azure storage account `giellaltcntr`: every container in
it is a store, and admins create them with `blobby store create`.

Run the commands below in a normal terminal, not an agent session, so the
secrets never land in a log.

## 1. The storage account

`giellaltcntr`. The server signs its links with the account key, so
shared-key access must stay on. That key controls the whole account:
anything else kept in it is as open to the server as the stores are. Its
key is in `secrets/blobby-azure-key.sops.yaml`.

## 2. The GitHub App and its teams

The GitHub App is `divvun-blobby`, installed on giellalt; `blobby.styx`
holds its client ID and the installation's ID, the number at the end of the
installation's settings URL. The App ID is not used. It needs:

- **Callback URL** `https://data.giellalt.org/auth/github/callback`
- **Enable Device Flow** on: `blobby login` signs in with it
- **Permissions**: Organization → Members, read-only, so it can read team
  memberships, and nothing else

Its client secret and private key go in `blobby-github`, step 3.

The teams are giellalt's `blob-access`, whose members read and upload in
every store, and `blob-admins`, whose members also delete files and create
and remove stores.

## 3. The secrets

`.sops.yaml` at the repository's root encrypts `deploy/secrets/*.sops.yaml`
to k8s-config's age key, whose private half only Argo CD holds. Nobody else
can decrypt these files, so each Secret is a file of its own, made whole
from its command, and replacing a value means running its command again.
Reloader restarts the server when a Secret changes.

Run them in a normal terminal, not an agent session, so the values never
land in a log. Until all three files are in git, Argo CD cannot render this
directory.

**The storage key**, `blobby-azure-key`, from the key on the clipboard:

```sh
f=deploy/secrets/blobby-azure-key.sops.yaml
kubectl create secret generic blobby-azure-key -n blobby --dry-run=client -o yaml \
  --from-file=azure-key=<(pbpaste | tr -d '\r\n') |
  sops encrypt --filename-override "$f" --input-type yaml --output-type yaml /dev/stdin > "$f"
```

**The database URL**, `blobby-database-url`. Its password is also in
k8s-config's `kustomize/postgres/secrets/blobby-owner.sops.yaml`, which
postgres-db sets on the role, so make both from one value. Hex, so it needs
no escaping in the URL.

The URL says `sslmode=disable`. blobby checks PostgreSQL's certificate only
against Mozilla's roots, and treats any other `sslmode` as `require`;
postgres-db's certificate comes from CloudNativePG's own CA, so a TLS
connection would be refused. The connection stays in the cluster, and
postgres-db's network policy admits only this pod.

```sh
pw=$(openssl rand -hex 32)

f=deploy/secrets/blobby-database-url.sops.yaml
kubectl create secret generic blobby-database-url -n blobby --dry-run=client -o yaml \
  --from-literal=database-url="postgres://blobby:$pw@postgres-db-rw.postgres.svc:5432/blobby?sslmode=disable" |
  sops encrypt --filename-override "$f" --input-type yaml --output-type yaml /dev/stdin > "$f"

# In divvun/k8s-config:
f=kustomize/postgres/secrets/blobby-owner.sops.yaml
sops encrypt --filename-override "$f" --input-type yaml --output-type yaml /dev/stdin > "$f" <<EOF
apiVersion: v1
kind: Secret
type: kubernetes.io/basic-auth
metadata:
  name: blobby-owner
  namespace: postgres
stringData:
  username: blobby
  password: $pw
EOF
unset pw
```

**The GitHub App's secrets**, `blobby-github`: its client secret and
private key, together.

```sh
read -rs client_secret   # paste the client secret
f=deploy/secrets/blobby-github.sops.yaml
kubectl create secret generic blobby-github -n blobby --dry-run=client -o yaml \
  --from-literal=github-client-secret="$client_secret" \
  --from-file=github-app.pem=<path to the downloaded private key> |
  sops encrypt --filename-override "$f" --input-type yaml --output-type yaml /dev/stdin > "$f"
unset client_secret
```

Then delete the downloaded private key.

## 4. The host

A DNS record for `data.giellalt.org`, pointing where the cluster's other
hosts point: `stats.giellalt.org` is a CNAME to `api.giellalt.org`.

## 5. The k8s-config change

blobby as a tenant of `postgres-db` (its role, database, `pg_hba` line and
network policy rule, with the owner's Secret from step 3), the `blobby`
namespace and its baseline policy, the certificate for data.giellalt.org,
and the `blobby` Application. Merge it only together with
`kustomize/postgres/secrets/blobby-owner.sops.yaml`: postgres-db's directory
does not render without that file.

The Application's image is a placeholder digest until step 8 pins the first
image, so its pod waits in `ImagePullBackOff` until then.

## 6. The schema

The server does not make its own tables. Once postgres-db has the `blobby`
database, load `crates/blobby-server/resources/schema.sql` into it as the
owner, so the tables are the server's:

```sh
P=$(kubectl -n postgres get pod -l cnpg.io/cluster=postgres-db,cnpg.io/instanceRole=primary -o name)
kubectl -n postgres exec -i "$P" -c postgres -- \
  psql -X -v ON_ERROR_STOP=1 -d blobby -c 'SET ROLE blobby' -f - \
  < crates/blobby-server/resources/schema.sql
```

It is not idempotent: run it once.

## 7. Pulling the image

The repository is public. Make the `blobby` package on ghcr.io public once
the first image is pushed, and no pull secret is needed. Until then, or to
keep it private, make `ghcr-secret` in the `blobby` namespace from a classic
PAT with `read:packages`, as for pahkat-server and teaksta:

```sh
kubectl create secret docker-registry ghcr-secret -n blobby \
  --docker-server=ghcr.io --docker-username=<github-user> \
  --docker-password=<PAT with read:packages>
```

## 8. The first image

divvun-actions' `blobby` pipeline builds and pushes
`ghcr.io/divvun/blobby:sha-<commit>` on every push to `main` and pins its
digest in the Application. Merge it, make the `blobby` Buildkite pipeline for
divvun/blobby, then build `main`.

## 9. Check

```sh
curl https://data.giellalt.org/api/v1/info
kubectl -n blobby logs deploy/blobby
blobby login --server https://data.giellalt.org
```
