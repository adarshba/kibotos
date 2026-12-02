use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use kibotos_core::webhook::HookEvent;
use kibotos_core::{Event, Matcher, PullState, Restriction, Role, Scope, TeamRole, Visibility};
use kibotos_db::branch_permissions::{self, NewPermission};
use kibotos_db::pulls::{self, NewPull};
use kibotos_db::repos::{self, NewRepo};
use kibotos_db::ssh_keys::{self, NewDeployKey, NewKey};
use kibotos_db::tokens::{self, NewToken};
use kibotos_db::users::{self, NewUser, User};
use kibotos_db::webhooks::{self, NewHook};
use kibotos_db::{orgs, teams};
use kibotos_git::Store;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_kibotos");

struct Server {
    child: Child,
    http: SocketAddr,
    ssh: SocketAddr,
    data: TempDir,
    home: TempDir,
    db: PgPool,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn database_url(db: &PgPool) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let name = db.connect_options().get_database().unwrap().to_owned();
    let (server, _) = base.rsplit_once('/').unwrap();
    format!("{server}/{name}")
}

async fn start(db: PgPool) -> Server {
    kibotos_db::migrate(&db).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut child = Command::new(BIN)
        .arg("serve")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("NO_COLOR", "1")
        .env("RUST_LOG", "info")
        .env("KIBOTOS_DATABASE_URL", database_url(&db))
        .env("KIBOTOS_BIND", "127.0.0.1:0")
        .env("KIBOTOS_SSH_BIND", "127.0.0.1:0")
        .env("KIBOTOS_DATA_DIR", data.path())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (found, addresses) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("server: {line}");
            for (marker, kind) in [
                (" ssh listening addr=", "ssh"),
                (" listening addr=", "http"),
            ] {
                if let Some((_, addr)) = line.split_once(marker) {
                    let _ = found.send((kind, addr.trim().parse::<SocketAddr>().unwrap()));
                    break;
                }
            }
        }
    });
    let (mut http, mut ssh) = (None, None);
    while http.is_none() || ssh.is_none() {
        match addresses
            .recv_timeout(Duration::from_secs(30))
            .expect("server did not start")
        {
            ("http", addr) => http = Some(addr),
            (_, addr) => ssh = Some(addr),
        }
    }
    Server {
        child,
        http: http.unwrap(),
        ssh: ssh.unwrap(),
        data,
        home: tempfile::tempdir().unwrap(),
        db,
    }
}

impl Server {
    async fn user(&self, name: &str) -> User {
        users::create(
            &self.db,
            NewUser {
                username: name,
                email: &format!("{name}@example.com"),
                display_name: "",
                password_hash: "unused",
                is_admin: false,
            },
        )
        .await
        .unwrap()
    }

    async fn token(&self, user: &User, scope: Scope) -> String {
        let secret = format!(
            "kbt_{}_{}_{}",
            user.username,
            scope.as_str(),
            "x".repeat(40)
        );
        tokens::create(
            &self.db,
            NewToken {
                user_id: user.id,
                name: scope.as_str(),
                token_hash: &Sha256::digest(secret.as_bytes()),
                scopes: &[scope],
                expires_at: None,
            },
        )
        .await
        .unwrap();
        secret
    }

    async fn repo(&self, owner: &User, name: &str) -> repos::Repo {
        let mut conn = self.db.acquire().await.unwrap();
        let repo = repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name,
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap();
        Store::open(self.data.path())
            .await
            .unwrap()
            .init_bare(&repo.owner, &repo.name, repo.id)
            .await
            .unwrap();
        repo
    }

    async fn repo_of(&self, owner_id: i64, name: &str) -> repos::Repo {
        let mut conn = self.db.acquire().await.unwrap();
        let repo = repos::insert(
            &mut conn,
            NewRepo {
                owner_id,
                name,
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap();
        Store::open(self.data.path())
            .await
            .unwrap()
            .init_bare(&repo.owner, &repo.name, repo.id)
            .await
            .unwrap();
        repo
    }

    async fn deploy(&self, repo: &repos::Repo, public: &str, read_only: bool) -> i64 {
        let key = ssh_key::PublicKey::from_openssh(public.trim()).unwrap();
        let fingerprint = key.fingerprint(ssh_key::HashAlg::Sha256).to_string();
        ssh_keys::deploy_create(
            &self.db,
            NewDeployKey {
                repo_id: repo.id,
                title: "ci",
                public_key: public.trim(),
                fingerprint: &fingerprint,
                read_only,
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn reload(&self, repo: &repos::Repo) -> repos::Repo {
        repos::find(&self.db, &repo.owner, &repo.name, None)
            .await
            .unwrap()
            .unwrap()
            .repo
    }

    fn bare(&self, repo: &repos::Repo) -> PathBuf {
        self.data
            .path()
            .join(format!("repos/{}/{}.git", repo.owner, repo.name))
    }

    fn http_url(&self, login: Option<(&str, &str)>, path: &str) -> String {
        let login = login.map_or(String::new(), |(user, password)| {
            format!("{user}:{password}@")
        });
        format!("http://{login}{}/{path}", self.http)
    }

    fn git(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args(["-c", "user.name=A", "-c", "user.email=a@example.com"])
            .args(["-c", "init.defaultBranch=main", "-c", "protocol.version=2"])
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", self.ssh_command())
            .output()
            .unwrap()
    }

    fn ok(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.git(dir, args);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "git {args:?}: {stderr}");
        stderr
    }

    fn fails(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.git(dir, args);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!output.status.success(), "git {args:?} succeeded: {stderr}");
        stderr
    }

    fn ssh_command(&self) -> String {
        let home = self.home.path().display();
        format!(
            "ssh -F /dev/null -i {home}/id_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes \
             -o UserKnownHostsFile={home}/known_hosts -o StrictHostKeyChecking=accept-new -p {}",
            self.ssh.port()
        )
    }

    fn ssh_url(&self, path: &str) -> String {
        format!("ssh://git@127.0.0.1:{}/{path}", self.ssh.port())
    }

    fn keygen(&self) -> String {
        let key = self.home.path().join("id_ed25519");
        let _ = std::fs::remove_file(&key);
        let _ = std::fs::remove_file(key.with_extension("pub"));
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(&key)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::read_to_string(key.with_extension("pub")).unwrap()
    }

    async fn register(&self, user: &User, public: &str) -> i64 {
        let key = ssh_key::PublicKey::from_openssh(public.trim()).unwrap();
        let fingerprint = key.fingerprint(ssh_key::HashAlg::Sha256).to_string();
        ssh_keys::create(
            &self.db,
            NewKey {
                user_id: user.id,
                title: "laptop",
                public_key: public.trim(),
                fingerprint: &fingerprint,
            },
        )
        .await
        .unwrap()
        .id
    }

    fn ssh(&self, command: &[&str]) -> Output {
        Command::new("sh")
            .arg("-c")
            .arg(format!("{} git@127.0.0.1 \"$@\"", self.ssh_command()))
            .arg("ssh")
            .args(command)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.home.path())
            .output()
            .unwrap()
    }
}

fn work(name: &str, root: &TempDir) -> PathBuf {
    let dir = root.path().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn head(bare: &Path) -> String {
    std::fs::read_to_string(bare.join("HEAD")).unwrap()
}

#[sqlx::test]
async fn http_clone_and_push_with_a_token(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let write_token = server.token(&alice, Scope::RepoWrite).await;
    let read_token = server.token(&alice, Scope::RepoRead).await;
    let root = tempfile::tempdir().unwrap();

    let url = server.http_url(Some(("alice", &write_token)), "alice/kibotos.git");
    server.ok(root.path(), &["clone", &url, "first"]);
    let first = root.path().join("first");
    write(&first, "README.md", "# kibotos\n");
    write(&first, "src/main.rs", "fn main() {}\n");
    server.ok(&first, &["add", "."]);
    server.ok(&first, &["commit", "-m", "first"]);
    server.ok(&first, &["push", "origin", "main"]);

    let pushed = server.reload(&repo).await;
    assert!(pushed.pushed_at.is_some());
    assert_eq!(pushed.default_branch, "main");
    assert_eq!(head(&server.bare(&repo)), "ref: refs/heads/main\n");

    let url = server.http_url(Some(("alice", &read_token)), "alice/kibotos");
    server.ok(root.path(), &["clone", &url, "second"]);
    let second = root.path().join("second");
    assert_eq!(
        std::fs::read_to_string(second.join("src/main.rs")).unwrap(),
        "fn main() {}\n"
    );
    write(&second, "more.txt", "x");
    server.ok(&second, &["add", "."]);
    server.ok(&second, &["commit", "-m", "more"]);
    let refused = server.fails(&second, &["push", "origin", "main"]);
    assert!(
        refused.contains("403"),
        "a repo:read token cannot push: {refused}"
    );

    let anonymous = server.http_url(None, "alice/kibotos.git");
    let refused = server.fails(root.path(), &["clone", &anonymous, "third"]);
    assert!(refused.contains("could not read Username"), "{refused}");
    let wrong = server.http_url(Some(("alice", "kbt_wrong")), "alice/kibotos.git");
    let refused = server.fails(root.path(), &["clone", &wrong, "fourth"]);
    assert!(refused.contains("Authentication failed"), "{refused}");
}

#[sqlx::test]
async fn a_push_with_a_ci_config_queues_a_pipeline_and_says_so(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("ci", &root);
    server.ok(&dir, &["init", "-b", "main"]);
    write(&dir, "README.md", "x\n");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "no ci yet"]);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");
    let said = server.ok(&dir, &["push", &url, "main"]);
    assert!(!said.contains("pipeline"), "{said}");

    write(
        &dir,
        ".kibotos-ci.yml",
        "jobs:\n  build: {image: alpine:3.22, script: [make]}\n",
    );
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "ci"]);
    let said = server.ok(
        &dir,
        &[
            "push",
            &url,
            "main",
            "main:refs/heads/next",
            "main:refs/tags/v1",
        ],
    );
    let rows: Vec<(i64, String, String, String, Option<i64>)> = sqlx::query_as(
        "select id, ref, trigger, status, actor_id from pipelines where repo_id = $1 order by id",
    )
    .bind(repo.id)
    .fetch_all(&server.db)
    .await
    .unwrap();
    let refs: Vec<&str> = rows.iter().map(|row| row.1.as_str()).collect();
    assert_eq!(
        refs,
        ["refs/heads/main", "refs/heads/next"],
        "tags get no pipeline"
    );
    for (id, refname, trigger, status, actor) in &rows {
        let branch = refname.trim_start_matches("refs/heads/");
        assert!(
            said.contains(&format!(
                "remote: kibotos: pipeline #{id} queued for {branch}"
            )),
            "{said}"
        );
        assert_eq!(
            (trigger.as_str(), status.as_str(), *actor),
            ("push", "queued", Some(alice.id))
        );
    }

    write(&dir, ".kibotos-ci.yml", "jobs:\n  build: {image: x}\n");
    server.ok(&dir, &["commit", "-am", "broken"]);
    let said = server.ok(&dir, &["push", &url, "main"]);
    assert!(
        said.contains("failed for main: .kibotos-ci.yml has errors"),
        "{said}"
    );
}

#[sqlx::test]
async fn first_push_of_trunk_makes_it_the_default_branch(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("trunk", &root);
    server.ok(&dir, &["init", "-b", "trunk"]);
    write(&dir, "a.txt", "a");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");
    server.ok(&dir, &["push", &url, "trunk", "trunk:refs/tags/v1"]);

    assert_eq!(head(&server.bare(&repo)), "ref: refs/heads/trunk\n");
    assert_eq!(server.reload(&repo).await.default_branch, "trunk");
    server.ok(root.path(), &["clone", &url, "clone"]);
    assert!(
        root.path().join("clone/a.txt").exists(),
        "clone checks out trunk"
    );
}

#[sqlx::test]
async fn pushes_update_and_decline_their_pull_requests(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");
    server.ok(&dir, &["init", "-b", "main"]);
    write(&dir, "a.txt", "a\n");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    server.ok(&dir, &["checkout", "-b", "feature"]);
    write(&dir, "b.txt", "b\n");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "b"]);
    server.ok(&dir, &["push", &url, "main", "feature"]);
    let bare = git2::Repository::open_bare(server.bare(&repo)).unwrap();
    let tip = |name: &str| {
        bare.find_reference(name)
            .ok()
            .and_then(|r| r.target())
            .map(|oid| oid.to_string())
    };
    let first = tip("refs/heads/feature").unwrap();

    let mut conn = server.db.acquire().await.unwrap();
    let number = pulls::create(
        &mut conn,
        NewPull {
            repo_id: repo.id,
            author_id: alice.id,
            title: "b",
            body: "",
            source: "feature",
            target: "main",
            head_sha: &first,
            draft: false,
            reviewers: &[],
        },
    )
    .await
    .unwrap();

    write(&dir, "c.txt", "c\n");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "c"]);
    server.ok(&dir, &["push", &url, "feature"]);
    let second = tip("refs/heads/feature").unwrap();
    assert_eq!(
        tip(&format!("refs/pull/{number}/head")).as_deref(),
        Some(second.as_str())
    );
    let pull = pulls::find(&server.db, repo.id, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pull.head_sha, second);
    assert_eq!(pull.base_sha, tip("refs/heads/main"));
    assert_eq!(pull.ahead, 2);
    let events = pulls::events(&server.db, repo.id, pull.summary.id)
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .map(|item| (item.actor.clone(), item.event.clone()))
            .collect::<Vec<_>>(),
        [(
            Some("alice".to_owned()),
            Event::Updated {
                from: first,
                to: second.clone(),
                added: 1,
                forced: false
            }
        )]
    );

    server.ok(&dir, &["push", &url, "--delete", "feature"]);
    let pull = pulls::find(&server.db, repo.id, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pull.summary.state, PullState::Declined);
    assert_eq!(
        tip(&format!("refs/pull/{number}/head")),
        Some(second),
        "the head stays reachable"
    );
}

#[sqlx::test]
async fn the_hook_refuses_refs_outside_branches_and_tags(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init"]);
    write(&dir, "a.txt", "a");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");

    let refused = server.fails(&dir, &["push", &url, "HEAD:refs/pull/1/head"]);
    assert!(
        refused.contains("remote: kibotos: refs/pull/1/head refused: only branches"),
        "{refused}"
    );
    assert!(!server.bare(&repo).join("refs/pull").exists());
    assert_eq!(server.reload(&repo).await.pushed_at, None);
}

#[sqlx::test]
async fn pushes_of_objects_that_fail_fsck_are_rejected(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init"]);
    write(
        &dir,
        ".gitmodules",
        "[submodule \"x\"]\n\tpath = x\n\turl = -u./payload\n",
    );
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");

    let refused = server.fails(&dir, &["push", &url, "main"]);
    assert!(refused.contains("gitmodulesUrl"), "{refused}");
    assert!(
        Store::open(server.data.path())
            .await
            .unwrap()
            .stats("alice", "kibotos")
            .await
            .unwrap()
            .empty
    );
    assert_eq!(server.reload(&repo).await.pushed_at, None);
}

#[sqlx::test]
async fn a_phase_one_repo_without_hooks_takes_a_push_and_gets_them(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "kibotos").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let hooks = server.bare(&repo).join("hooks");
    std::fs::remove_file(hooks.join("pre-receive")).unwrap();
    std::fs::remove_file(hooks.join("post-receive")).unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init"]);
    write(&dir, "a.txt", "a");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    let url = server.http_url(Some(("alice", &token)), "alice/kibotos.git");
    server.ok(&dir, &["push", &url, "main"]);

    assert!(hooks.join("pre-receive").exists());
    assert!(
        server.reload(&repo).await.pushed_at.is_some(),
        "post-receive ran"
    );
}

#[sqlx::test]
async fn ssh_clone_and_push_with_a_registered_key(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let bob = server.user("bob").await;
    let repo = server.repo(&alice, "kibotos").await;
    server.repo(&bob, "private").await;
    let key = server.register(&alice, &server.keygen()).await;
    let root = tempfile::tempdir().unwrap();

    let url = server.ssh_url("alice/kibotos.git");
    server.ok(root.path(), &["clone", &url, "first"]);
    let first = root.path().join("first");
    server.ok(&first, &["checkout", "-b", "feature/x"]);
    write(&first, "new.txt", "new\n");
    server.ok(&first, &["add", "."]);
    server.ok(&first, &["commit", "-m", "new"]);
    server.ok(&first, &["push", "origin", "feature/x"]);

    let pushed = server.reload(&repo).await;
    assert!(pushed.pushed_at.is_some());
    assert_eq!(
        pushed.default_branch, "feature/x",
        "the only branch becomes HEAD"
    );
    let (used,): (Option<time::OffsetDateTime>,) =
        sqlx::query_as("select last_used_at from ssh_keys where id = $1")
            .bind(key)
            .fetch_one(&server.db)
            .await
            .unwrap();
    assert!(used.is_some());

    server.ok(
        root.path(),
        &["clone", "--branch", "feature/x", &url, "second"],
    );
    assert!(root.path().join("second/new.txt").exists());

    let refused = server.fails(
        root.path(),
        &["clone", &server.ssh_url("bob/private.git"), "x"],
    );
    assert!(
        refused.contains("kibotos: repository bob/private not found"),
        "{refused}"
    );

    let shell = server.ssh(&[]);
    assert!(!shell.status.success());
    let stderr = String::from_utf8_lossy(&shell.stderr);
    assert!(
        stderr.contains("Hi alice, kibotos has no shell access"),
        "{stderr}"
    );
    let exec = server.ssh(&["ls", "/"]);
    let stderr = String::from_utf8_lossy(&exec.stderr);
    assert!(
        stderr.contains("only git-upload-pack and git-receive-pack are allowed"),
        "{stderr}"
    );

    server.keygen();
    let refused = server.fails(root.path(), &["clone", &url, "third"]);
    assert!(
        refused.contains("Permission denied (publickey)"),
        "{refused}"
    );
}

#[sqlx::test]
async fn ssh_push_needs_write_access(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let bob = server.user("bob").await;
    let repo = server.repo(&alice, "kibotos").await;
    sqlx::query("insert into collaborators (repo_id, user_id, role) values ($1, $2, 'reporter')")
        .bind(repo.id)
        .bind(bob.id)
        .execute(&server.db)
        .await
        .unwrap();
    server.register(&bob, &server.keygen()).await;
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init"]);
    write(&dir, "a.txt", "a");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);

    let refused = server.fails(&dir, &["push", &server.ssh_url("alice/kibotos"), "main"]);
    assert!(
        refused.contains("kibotos: you have no write access to alice/kibotos"),
        "{refused}"
    );
    server.ok(
        root.path(),
        &["clone", "git@127.0.0.1:/alice/kibotos.git", "read"],
    );
}

async fn protect(
    db: &PgPool,
    repo: &repos::Repo,
    matcher: Matcher,
    kind: Restriction,
    exempt: &[i64],
) -> i64 {
    let mut conn = db.acquire().await.unwrap();
    branch_permissions::create(
        &mut conn,
        repo.id,
        NewPermission {
            matcher: &matcher,
            kind,
            exempt,
        },
    )
    .await
    .unwrap()
    .id
}

async fn unprotect(db: &PgPool, repo: &repos::Repo, id: i64) {
    let mut conn = db.acquire().await.unwrap();
    assert!(
        branch_permissions::delete(&mut conn, repo.id, id)
            .await
            .unwrap()
    );
}

#[sqlx::test]
async fn branch_permissions_refuse_pushes_over_http_and_ssh(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let bob = server.user("bob").await;
    let carol = server.user("carol").await;
    let repo = server.repo(&alice, "kibotos").await;
    for user in [&bob, &carol] {
        sqlx::query(
            "insert into collaborators (repo_id, user_id, role) values ($1, $2, 'developer')",
        )
        .bind(repo.id)
        .bind(user.id)
        .execute(&server.db)
        .await
        .unwrap();
    }
    let url = |user: &User, token: &str| {
        server.http_url(Some((&user.username, token)), "alice/kibotos.git")
    };
    let alice_url = url(&alice, &server.token(&alice, Scope::RepoWrite).await);
    let bob_url = url(&bob, &server.token(&bob, Scope::RepoWrite).await);
    let carol_url = url(&carol, &server.token(&carol, Scope::RepoWrite).await);
    server.register(&bob, &server.keygen()).await;
    let ssh_url = server.ssh_url("alice/kibotos.git");
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    let commit = |name: &str| {
        write(&dir, name, name);
        server.ok(&dir, &["add", "."]);
        server.ok(&dir, &["commit", "-m", name]);
    };
    server.ok(&dir, &["init", "-b", "main"]);
    commit("a");
    server.ok(&dir, &["push", &alice_url, "main", "main:release/1"]);
    let bare = git2::Repository::open_bare(server.bare(&repo)).unwrap();
    let tip = |name: &str| {
        bare.find_reference(name)
            .ok()
            .and_then(|r| r.target())
            .map(|oid| oid.to_string())
    };
    let head = || {
        String::from_utf8(server.git(&dir, &["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned()
    };

    let read_only = protect(
        &server.db,
        &repo,
        Matcher::Branch("main".into()),
        Restriction::ReadOnly,
        &[carol.id],
    )
    .await;
    commit("b");
    let before = tip("refs/heads/main");
    let refusal = "remote: kibotos: refs/heads/main refused: main is read-only (branch permission \"main\"); ask a repo admin for an exemption";
    let refused = server.fails(&dir, &["push", &bob_url, "main"]);
    assert!(refused.contains(refusal), "http: {refused}");
    let refused = server.fails(&dir, &["push", &ssh_url, "main"]);
    assert!(refused.contains(refusal), "ssh: {refused}");
    let refused = server.fails(&dir, &["push", &alice_url, "main"]);
    assert!(
        refused.contains(refusal),
        "owners are not exempt: {refused}"
    );
    assert_eq!(tip("refs/heads/main"), before);
    server.ok(&dir, &["push", &carol_url, "main"]);
    assert_eq!(tip("refs/heads/main"), Some(head()), "carol is exempt");
    unprotect(&server.db, &repo, read_only).await;

    protect(
        &server.db,
        &repo,
        Matcher::Pattern("release/*".into()),
        Restriction::NoDeletes,
        &[],
    )
    .await;
    let refused = server.fails(&dir, &["push", &bob_url, ":release/1"]);
    assert!(
        refused.contains("refs/heads/release/1 refused: release/1 can't be deleted (branch permission \"release/*\")"),
        "{refused}"
    );
    assert!(tip("refs/heads/release/1").is_some());

    protect(
        &server.db,
        &repo,
        Matcher::Any,
        Restriction::FastForwardOnly,
        &[],
    )
    .await;
    server.ok(&dir, &["commit", "--amend", "-m", "b rewritten"]);
    let refused = server.fails(&dir, &["push", "--force", &ssh_url, "main"]);
    assert!(
        refused.contains("refs/heads/main refused: main can't be rewritten (branch permission \"any branch\"); pull, then push without --force"),
        "{refused}"
    );
    server.ok(&dir, &["reset", "--hard", "HEAD@{1}"]);
    commit("c");
    server.ok(&dir, &["push", &bob_url, "main"]);
    assert_eq!(tip("refs/heads/main"), Some(head()), "a fast-forward lands");

    protect(
        &server.db,
        &repo,
        Matcher::Branch("main".into()),
        Restriction::PullRequestOnly,
        &[],
    )
    .await;
    protect(
        &server.db,
        &repo,
        Matcher::Pattern("refs/tags/**".into()),
        Restriction::ReadOnly,
        &[],
    )
    .await;
    commit("d");
    let refused = server.fails(&dir, &["push", &bob_url, "main", "HEAD:refs/tags/v1"]);
    for line in [
        "refs/heads/main refused: main takes changes only through pull requests (branch permission \"main\"); push another branch and open one",
        "refs/tags/v1 refused: v1 is read-only (branch permission \"refs/tags/**\")",
    ] {
        assert!(refused.contains(line), "{refused}");
    }
    assert_eq!(tip("refs/tags/v1"), None);
    server.ok(&dir, &["push", &bob_url, "main:feature"]);
    assert_eq!(tip("refs/heads/feature"), Some(head()));
}

#[test]
fn pre_receive_refuses_the_push_when_the_database_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("kibotos.git");
    let repo = git2::Repository::init_bare(&bare).unwrap();
    let tree = repo
        .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
        .unwrap();
    let who = git2::Signature::now("A", "a@example.com").unwrap();
    let commit = repo.commit(None, &who, &who, "x", &tree, &[]).unwrap();

    let mut hook = Command::new(BIN)
        .args(["hook", "pre-receive"])
        .current_dir(&bare)
        .env_clear()
        .env(
            "KIBOTOS_DATABASE_URL",
            "postgres://kibotos@127.0.0.1:1/kibotos",
        )
        .env("KIBOTOS_REPO_ID", "1")
        .env("KIBOTOS_USER_ID", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        hook.stdin.take().unwrap(),
        "{} {commit} refs/heads/main",
        "0".repeat(40)
    )
    .unwrap();
    let output = hook.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("kibotos: could not check branch permissions"),
        "{stderr}"
    );
}

#[sqlx::test]
async fn serve_stops_cleanly_on_sigterm(db: PgPool) {
    let mut server = start(db).await;
    let killed = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    for _ in 0..100 {
        if let Some(status) = server.child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("serve did not stop within 10 s");
}

#[sqlx::test]
async fn runner_token_create_prints_only_the_token(db: PgPool) {
    kibotos_db::migrate(&db).await.unwrap();
    let output = Command::new(BIN)
        .args(["runner-token", "create", "--name", "r1"])
        .env_clear()
        .env("RUST_LOG", "info")
        .env("KIBOTOS_DATABASE_URL", database_url(&db))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let token = stdout.strip_suffix('\n').unwrap_or_default();
    assert!(
        token.len() == 47
            && token.starts_with("kbr_")
            && token[4..].bytes().all(|b| b.is_ascii_alphanumeric()),
        "stdout is the token alone: {stdout:?}"
    );
    assert!(stderr.contains("runner created"), "{stderr}");
}

#[test]
fn post_receive_keeps_the_push_when_the_database_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("kibotos.git");
    let repo = git2::Repository::init_bare(&bare).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    let tree = repo
        .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
        .unwrap();
    let who = git2::Signature::now("A", "a@example.com").unwrap();
    let commit = repo
        .commit(Some("refs/heads/trunk"), &who, &who, "x", &tree, &[])
        .unwrap();

    let mut hook = Command::new(BIN)
        .args(["hook", "post-receive"])
        .current_dir(&bare)
        .env_clear()
        .env(
            "KIBOTOS_DATABASE_URL",
            "postgres://kibotos@127.0.0.1:1/kibotos",
        )
        .env("KIBOTOS_REPO_ID", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        hook.stdin.take().unwrap(),
        "{} {commit} refs/heads/trunk",
        "0".repeat(40)
    )
    .unwrap();
    let output = hook.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("the push was not recorded"), "{stderr}");
    assert_eq!(
        head(&bare),
        "ref: refs/heads/trunk\n",
        "HEAD adopted anyway"
    );
}

#[test]
fn hooks_fail_closed_without_the_kibotos_environment() {
    let output = Command::new(BIN)
        .args(["hook", "pre-receive"])
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[sqlx::test]
async fn a_team_grant_lets_its_members_push_over_http_and_ssh_until_it_is_removed(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let carol = server.user("carol").await;
    let acme = orgs::create(
        &server.db,
        orgs::NewOrg {
            name: "acme",
            display_name: "",
            description: "",
        },
        alice.id,
    )
    .await
    .unwrap();
    let repo = server.repo_of(acme.id, "app").await;
    let devs = teams::create(&server.db, acme.id, "devs", "")
        .await
        .unwrap();
    teams::set_member(&server.db, devs.id, carol.id)
        .await
        .unwrap();
    let token = server.token(&carol, Scope::RepoWrite).await;
    server.register(&carol, &server.keygen()).await;
    let http = server.http_url(Some(("carol", &token)), "acme/app.git");
    let ssh = server.ssh_url("acme/app.git");
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init", "-b", "main"]);
    let commit = |name: &str| {
        write(&dir, name, name);
        server.ok(&dir, &["add", "."]);
        server.ok(&dir, &["commit", "-m", name]);
    };
    commit("a");
    let refused = server.fails(&dir, &["push", &http, "main"]);
    assert!(
        refused.contains("404") || refused.contains("not found"),
        "{refused}"
    );
    let refused = server.fails(&dir, &["push", &ssh, "main"]);
    assert!(
        refused.contains("repository acme/app not found"),
        "{refused}"
    );

    teams::set_grant(&server.db, devs.id, acme.id, repo.id, TeamRole::Developer)
        .await
        .unwrap();
    server.ok(&dir, &["push", &http, "main"]);
    commit("b");
    server.ok(&dir, &["push", &ssh, "main"]);
    assert!(server.reload(&repo).await.pushed_at.is_some());

    teams::remove_grant(&server.db, devs.id, repo.id)
        .await
        .unwrap();
    commit("c");
    let refused = server.fails(&dir, &["push", &http, "main"]);
    assert!(
        refused.contains("404") || refused.contains("not found"),
        "{refused}"
    );
    let refused = server.fails(&dir, &["push", &ssh, "main"]);
    assert!(
        refused.contains("repository acme/app not found"),
        "{refused}"
    );
    orgs::set_member(&server.db, acme.id, carol.id, Role::Reporter)
        .await
        .unwrap();
    let refused = server.fails(&dir, &["push", &ssh, "main"]);
    assert!(
        refused.contains("you have no write access to acme/app"),
        "{refused}"
    );
}

#[sqlx::test]
async fn deploy_keys_reach_one_repo_and_push_only_when_writable(db: PgPool) {
    let server = start(db).await;
    let alice = server.user("alice").await;
    let repo = server.repo(&alice, "app").await;
    server.repo(&alice, "other").await;
    let token = server.token(&alice, Scope::RepoWrite).await;
    let hook = webhooks::create(
        &server.db,
        NewHook {
            repo_id: repo.id,
            url: "http://192.0.2.1/hook",
            events: &[HookEvent::Push],
            secret: "0123456789abcdef",
            active: true,
        },
    )
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = work("work", &root);
    server.ok(&dir, &["init", "-b", "main"]);
    write(&dir, "a.txt", "a");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "a"]);
    server.ok(
        &dir,
        &[
            "push",
            &server.http_url(Some(("alice", &token)), "alice/app.git"),
            "main",
        ],
    );

    let key = server.deploy(&repo, &server.keygen(), true).await;
    server.ok(
        root.path(),
        &["clone", &server.ssh_url("alice/app.git"), "clone"],
    );
    assert!(root.path().join("clone/a.txt").exists());
    let refused = server.fails(
        root.path(),
        &["clone", &server.ssh_url("alice/other.git"), "x"],
    );
    assert!(
        refused.contains("repository alice/other not found"),
        "{refused}"
    );
    write(&dir, "b.txt", "b");
    server.ok(&dir, &["add", "."]);
    server.ok(&dir, &["commit", "-m", "b"]);
    let refused = server.fails(&dir, &["push", &server.ssh_url("alice/app.git"), "main"]);
    assert!(refused.contains("deploy key is read-only"), "{refused}");
    let shell = server.ssh(&[]);
    assert!(String::from_utf8_lossy(&shell.stderr).contains("Hi deploy key"));

    sqlx::query("update ssh_keys set read_only = false where id = $1")
        .bind(key)
        .execute(&server.db)
        .await
        .unwrap();
    let rule = protect(
        &server.db,
        &repo,
        Matcher::Branch("main".into()),
        Restriction::ReadOnly,
        &[],
    )
    .await;
    let refused = server.fails(&dir, &["push", &server.ssh_url("alice/app.git"), "main"]);
    assert!(refused.contains("main is read-only"), "{refused}");
    unprotect(&server.db, &repo, rule).await;
    server.ok(&dir, &["push", &server.ssh_url("alice/app.git"), "main"]);

    let (deliveries, _) = webhooks::deliveries(&server.db, hook.id, 1).await.unwrap();
    assert_eq!(deliveries.len(), 2, "one push by alice, one by the key");
    let by_key = webhooks::delivery(&server.db, hook.id, deliveries[0].id)
        .await
        .unwrap()
        .unwrap()
        .request
        .body;
    assert_eq!(by_key["sender"], serde_json::json!({ "deploy_key": "ci" }));
    assert_eq!(by_key["ref"], "refs/heads/main");
    assert_eq!(by_key["head_commit"]["message"], "b\n");
    assert_eq!(by_key["repository"]["full_name"], "alice/app");
    let by_alice = webhooks::delivery(&server.db, hook.id, deliveries[1].id)
        .await
        .unwrap()
        .unwrap()
        .request
        .body;
    assert_eq!(
        by_alice["sender"],
        serde_json::json!({ "username": "alice" })
    );
    assert_eq!(by_alice["before"], serde_json::Value::Null);
}
