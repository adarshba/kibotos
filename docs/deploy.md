# Deploy kibotos

kibotos ships as one image. Docker Compose runs it next to Postgres 18. On every start the container
runs `kibotos migrate`, then `kibotos serve`. Code lives in a named volume, metadata in Postgres.

## Run with Compose

You need Docker Engine with Compose v2 and a checkout of this repository.

1. Write `.env` next to `compose.yaml`. Compose reads it as plain text and never runs `$(...)` in it, so
   let the shell write the values. Keep the password URL-safe, since it goes into a database URL.

   ```sh
   umask 077
   printf 'POSTGRES_PASSWORD=%s\nKIBOTOS_PUBLIC_URL=%s\n' "$(openssl rand -hex 24)" https://git.example.com > .env
   ```

2. Build and start. The first run builds the image.

   ```sh
   docker compose up --detach --wait
   ```

3. Create the first admin. It asks for the password twice (10 to 1024 characters). Reserved names such
   as `admin` are refused.

   ```sh
   docker compose exec kibotos kibotos admin create-user --username ada --email ada@example.com --admin
   ```

4. Open `KIBOTOS_PUBLIC_URL`. Sign-up is closed by default, so admins create the other accounts.

Ports: HTTP on 3000, git over SSH on 2222. Compose publishes HTTP on `127.0.0.1` only, so a TLS proxy
on the same host is the one way in. For HTTPS, put that proxy in front of port 3000 and set
`KIBOTOS_PUBLIC_URL` to the `https://` address, which marks the session cookie Secure. Add
`KIBOTOS_TRUSTED_PROXIES=<proxy address>` to `.env`, so sign-in limits count per client rather than per
proxy. To reach port 3000 from another host, such as a proxy on its own machine, add
`KIBOTOS_HTTP_HOST=0.0.0.0` and keep that port off the public network, since it speaks plain HTTP.
The SSH clone URL shown in the UI uses the port kibotos listens on, so publish SSH on the same host port,
`2222:2222`.

`/healthz` answers once the server is up; the image's health check uses it. `/readyz` also checks the
database and the repository store, for load balancers.

## CI runner (optional)

The runner starts job containers through the Docker socket. Access to that socket is root on the host,
so run untrusted jobs on a separate host.

```sh
docker compose exec kibotos kibotos runner-token create --name runner-1
```

Add the printed token and the socket's group id to `.env`, then start the `runner` profile:

```sh
printf 'KIBOTOS_RUNNER_TOKEN=%s\nDOCKER_GID=%s\n' kbr_... "$(stat -c %g /var/run/docker.sock)" >> .env
```

```sh
docker compose --profile runner up --detach
```

## Upgrade

1. Back up first ([backup.md](backup.md)).
2. Get the new image: check out the new release and run `docker compose build`, or pull it if you
   publish images to your own registry and point `image:` at it.
3. `docker compose up --detach --wait`. The container applies new migrations before it serves.

Migrations are additive only, so rolling back means running the previous image.

## Without containers

Run the `kibotos` binary with `git` on `PATH`: `kibotos migrate`, then `kibotos serve`. Set the variables
below in the service's environment.

## Environment

Server (`kibotos serve`; `migrate`, `admin` and `runner-token` read only `KIBOTOS_DATABASE_URL`):

| Variable | Default | In the image | Meaning |
|---|---|---|---|
| `KIBOTOS_DATABASE_URL` | required | set by `compose.yaml` | Postgres URL |
| `KIBOTOS_BIND` | `127.0.0.1:3000` | `0.0.0.0:3000` | HTTP listen address |
| `KIBOTOS_SSH_BIND` | `127.0.0.1:2222` | `0.0.0.0:2222` | SSH listen address |
| `KIBOTOS_DATA_DIR` | `./data` | `/var/lib/kibotos` | Git store (`repos/`) and SSH host key (`ssh/`) |
| `KIBOTOS_PUBLIC_URL` | unset | required by `compose.yaml` | Address users reach; `https://` makes the session cookie Secure |
| `KIBOTOS_SIGNUP` | `closed` | `closed` | `open` lets anyone create an account |
| `KIBOTOS_WEBHOOK_ALLOW` | empty | empty | Comma-separated CIDRs webhooks may reach despite the private-address block |
| `KIBOTOS_TRUSTED_PROXIES` | empty | empty | Comma-separated CIDRs of reverse proxies whose `X-Forwarded-For` names the client |
| `KIBOTOS_IMPORT_GIT_TIMEOUT` | `1800` | `1800` | Seconds one repository's git fetch may take in a Bitbucket import |
| `KIBOTOS_IMPORT_MAX_REPO_BYTES` | `4294967296` | same | Bytes one imported repository may hold |
| `RUST_LOG` | `info` | `info` | Log filter |

Under Compose, set a variable in `.env`. `compose.yaml` passes on `KIBOTOS_SIGNUP`, `KIBOTOS_WEBHOOK_ALLOW`,
`KIBOTOS_TRUSTED_PROXIES`, `KIBOTOS_IMPORT_GIT_TIMEOUT`, `KIBOTOS_IMPORT_MAX_REPO_BYTES`, `RUST_LOG` and the
runner's `KIBOTOS_RUNNER_CONCURRENCY`, `KIBOTOS_RUNNER_POLL_SECS`, `KIBOTOS_RUNNER_MEMORY` and
`KIBOTOS_RUNNER_CPUS`. The image fixes the rest.

Runner (`kibotos-runner`):

| Variable | Default | Meaning |
|---|---|---|
| `KIBOTOS_SERVER_URL` | required | Server base URL; `compose.yaml` sets `http://kibotos:3000` |
| `KIBOTOS_RUNNER_TOKEN` | required | `kbr_` token from Admin › Runners or `kibotos runner-token create` |
| `KIBOTOS_RUNNER_EXECUTOR` | `docker` | `docker` runs each job in a container on `DOCKER_HOST`; `process` runs it unisolated, for development |
| `KIBOTOS_RUNNER_CONCURRENCY` | `2` | Jobs at once, 1 to 64 |
| `KIBOTOS_RUNNER_POLL_SECS` | `5` | Seconds between claims when idle |
| `KIBOTOS_RUNNER_MEMORY` | `2g` | Memory per job container |
| `KIBOTOS_RUNNER_CPUS` | `2` | CPUs per job container |
| `DOCKER_HOST` | engine default | Container engine; `compose.yaml` mounts `/var/run/docker.sock` |
