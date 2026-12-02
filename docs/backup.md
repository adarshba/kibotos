# Back up and restore kibotos

Back up two things, together:

| What | Holds | Lost without it |
|---|---|---|
| Postgres | Users, tokens, SSH keys, issues, pull requests, CI history | Everything except code |
| Data dir (`/var/lib/kibotos` in the image) | `repos/`, the bare git repositories; `ssh/`, the SSH host key | Code; clients also see a changed host key |

The dump and the archive are secrets. The dump holds password hashes, webhook secrets and every private
repository's metadata; the archive holds the SSH host private key and every repository. The commands
below start with `umask 077`, so only you can read the files. Keep them that way wherever you store them.

Stop kibotos while you copy, so no push lands between the two copies. Postgres keeps running. If you
must back up live, dump the database first and copy the data dir second. Changes between the two copies
leave a mismatch after a restore:

| Between the dump and the copy | After the restore | Fix |
|---|---|---|
| A repository was deleted | A database row with no folder; it answers 404 | Delete it in kibotos, then create it again |
| A repository was created | A folder with no row. An empty one is reused; one with commits makes creating that name fail with 409 `path_occupied` | Remove `repos/<owner>/<name>.git` from the data dir |

## With Compose

Back up:

```sh
umask 077
docker compose stop kibotos
docker compose exec -T postgres pg_dump --username=kibotos --format=custom kibotos > kibotos.dump
docker compose run --rm --no-deps -T kibotos tar -C /var/lib/kibotos -czf - . > kibotos-data.tar.gz
docker compose start kibotos
```

Restore onto empty volumes, before kibotos has ever started there. Once it starts, migrations create
the tables and `pg_restore` stops at the first clash.

```sh
docker compose up --detach --wait postgres
docker compose exec -T postgres pg_restore --username=kibotos --dbname=kibotos --no-owner --exit-on-error < kibotos.dump
docker compose run --rm --no-deps -T kibotos tar -C /var/lib/kibotos -xzf - < kibotos-data.tar.gz
docker compose up --detach --wait
```

## Without containers

With `KIBOTOS_DATABASE_URL` and `KIBOTOS_DATA_DIR` set as for `kibotos serve`, and kibotos stopped:

```sh
umask 077
pg_dump --format=custom --file=kibotos.dump "$KIBOTOS_DATABASE_URL"
tar -C "$KIBOTOS_DATA_DIR" -czf kibotos-data.tar.gz .
```

Restore into an empty database and an empty data dir:

```sh
pg_restore --no-owner --exit-on-error --dbname="$KIBOTOS_DATABASE_URL" kibotos.dump
mkdir -p "$KIBOTOS_DATA_DIR"
tar -C "$KIBOTOS_DATA_DIR" -xzf kibotos-data.tar.gz
kibotos migrate
kibotos serve
```

Use a `pg_dump` of the server's major version or newer.

## Check the restore

Clone a repository, open an issue, and push one commit. Personal access tokens and SSH keys come back
with the database, so existing remotes keep working.
