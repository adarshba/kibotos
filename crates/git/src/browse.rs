use std::io::Cursor;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};

use git2::{Commit, ObjectType, Oid, Reference, Repository, Tree, TreeEntry};
use serde::Serialize;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, Chain, ReadBuf,
};
use tokio::process::{Child, ChildStdout};
use tokio::task;
use utoipa::ToSchema;

use crate::service::git;
use crate::{Error, Sha, Store, open};

const MAX_ENTRIES: usize = 2_000;
const MAX_VIEW: usize = 1024 * 1024;
const SNIFF: usize = 8 * 1024;
const REF_PREFIXES: [&str; 2] = ["refs/heads/", "refs/tags/"];
const README_NAMES: [&str; 2] = ["readme.md", "readme.markdown"];
const GREP_TIME: std::time::Duration = std::time::Duration::from_secs(5);
const GREP_PATH: usize = 4096;
const GREP_HITS: usize = 100;
const GREP_TEXT: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Match {
    pub path: String,
    pub line: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rev(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePath(String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Refs {
    #[serde(rename = "default_branch")]
    #[schema(required = true)]
    pub head: Option<String>,
    pub branches: Vec<Ref>,
    pub tags: Vec<Ref>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Ref {
    pub name: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
    #[schema(required = true)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Tree,
    Blob,
    Symlink,
    Submodule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Tree {
        commit: String,
        entries: Vec<Entry>,
        truncated: bool,
        readme: Option<(String, String)>,
    },
    Blob {
        commit: String,
        size: u64,
        body: Body,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Text(String),
    Image,
    Binary,
    Large,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Text,
    Image(&'static str),
    Binary,
}

pub struct Raw {
    pub size: u64,
    pub content: Content,
    reader: Chain<Cursor<Vec<u8>>, ChildStdout>,
    _child: Child,
}

pub struct Archive {
    stdout: ChildStdout,
    _child: Child,
}

impl AsyncRead for Archive {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

impl Rev {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let valid = is_hex_oid(text) || Reference::is_valid_name(&format!("refs/heads/{text}"));
        valid.then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TreePath {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let valid = text.is_empty()
            || text
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | "..") && !segment.contains('\0'));
        valid.then(|| Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsyncRead for Raw {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().reader).poll_read(cx, buf)
    }
}

impl Store {
    pub async fn refs(&self, owner: &str, name: &str) -> Result<Refs, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let head = head_branch(&repo)?;
            let mut refs = Refs {
                head,
                branches: Vec::new(),
                tags: Vec::new(),
            };
            for reference in repo.references()? {
                let reference = reference?;
                let Ok(full) = reference.name() else {
                    continue;
                };
                let Ok(commit) = reference.peel_to_commit() else {
                    continue;
                };
                let (list, name) = if let Some(name) = full.strip_prefix("refs/heads/") {
                    (&mut refs.branches, name)
                } else if let Some(name) = full.strip_prefix("refs/tags/") {
                    (&mut refs.tags, name)
                } else {
                    continue;
                };
                list.push(Ref {
                    name: name.to_owned(),
                    commit: commit.id().to_string(),
                });
            }
            let head = refs.head.as_deref();
            refs.branches.sort_by(|a, b| {
                (Some(&*a.name) != head, &a.name).cmp(&(Some(&*b.name) != head, &b.name))
            });
            refs.tags.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(refs)
        })
        .await?
    }

    pub async fn node(
        &self,
        owner: &str,
        name: &str,
        rev: &Rev,
        path: &TreePath,
    ) -> Result<Node, Error> {
        let git_dir = self.path(owner, name)?;
        let (rev, path) = (rev.clone(), path.clone());
        task::spawn_blocking(move || {
            let repo = open(&git_dir)?;
            let commit = resolve(&repo, &rev)?;
            let id = commit.id().to_string();
            let root = commit.tree()?;
            if path.0.is_empty() {
                return listing(&repo, &root, "", id);
            }
            let entry = find(&repo, &root, &path)?;
            match entry.kind() {
                Some(ObjectType::Tree) => listing(&repo, &repo.find_tree(entry.id())?, &path.0, id),
                Some(ObjectType::Blob) => {
                    let (size, body) = blob(&repo, entry.id())?;
                    Ok(Node::Blob {
                        commit: id,
                        size,
                        body,
                    })
                }
                _ => Err(Error::NoPath(path.0)),
            }
        })
        .await?
    }

    pub async fn raw(
        &self,
        owner: &str,
        name: &str,
        rev: &Rev,
        path: &TreePath,
    ) -> Result<Raw, Error> {
        let git_dir = self.path(owner, name)?;
        let (rev, path) = (rev.clone(), path.clone());
        let dir = git_dir.clone();
        let (oid, size) = task::spawn_blocking(move || {
            let repo = open(&dir)?;
            let root = resolve(&repo, &rev)?.tree()?;
            let entry = find(&repo, &root, &path)?;
            if entry.kind() != Some(ObjectType::Blob) {
                return Err(Error::NoPath(path.0));
            }
            let (size, _) = repo.odb()?.read_header(entry.id())?;
            Ok((entry.id(), size as u64))
        })
        .await??;

        let mut child = git()
            .arg("--git-dir")
            .arg(&git_dir)
            .args(["cat-file", "blob"])
            .arg(oid.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        let mut head = Vec::with_capacity(SNIFF);
        (&mut stdout)
            .take(SNIFF as u64)
            .read_to_end(&mut head)
            .await?;
        Ok(Raw {
            size,
            content: sniff(&head, head.len() as u64 == size),
            reader: Cursor::new(head).chain(stdout),
            _child: child,
        })
    }
}

impl Store {
    pub async fn archive(&self, owner: &str, name: &str, sha: &Sha) -> Result<Archive, Error> {
        let git_dir = self.path(owner, name)?;
        let dir = git_dir.clone();
        let oid = sha.oid()?;
        let missing = sha.as_str().to_owned();
        task::spawn_blocking(move || {
            open(&dir)?
                .find_commit(oid)
                .map(drop)
                .map_err(|_| Error::UnknownCommit(missing))
        })
        .await??;
        let mut child = git()
            .arg("--git-dir")
            .arg(&git_dir)
            .args(["archive", "--format=tar", "--prefix=workspace/"])
            .arg(oid.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        Ok(Archive {
            stdout,
            _child: child,
        })
    }
}

impl Store {
    pub async fn grep(
        &self,
        owner: &str,
        name: &str,
        sha: &Sha,
        query: &str,
    ) -> Result<(Vec<Match>, bool), Error> {
        let path = self.path(owner, name)?;
        if !path.is_dir() {
            return Err(Error::Missing(path));
        }
        let mut child = git()
            .arg("--git-dir")
            .arg(&path)
            .args(["-c", "core.quotePath=false", "grep", "-I", "-n", "-i", "-F"])
            .args(["--null", "--max-count=5", "-e", query, sha.as_str(), "--"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Io(std::io::Error::other("git grep has no stdout")))?;
        let mut found = Vec::new();
        let cut = tokio::time::timeout(
            GREP_TIME,
            matches(&mut BufReader::new(stdout), sha.as_str(), &mut found),
        )
        .await
        .unwrap_or(Ok(true));
        let _ = child.kill().await;
        let _ = child.wait().await;
        Ok((found, cut?))
    }
}

async fn matches(
    output: &mut (impl AsyncBufRead + Unpin),
    rev: &str,
    found: &mut Vec<Match>,
) -> std::io::Result<bool> {
    let prefix = format!("{rev}:");
    let (mut path, mut line, mut text) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        if output.fill_buf().await?.is_empty() {
            return Ok(false);
        }
        if found.len() == GREP_HITS {
            return Ok(true);
        }
        let complete = field(output, 0, GREP_PATH, &mut path).await?
            && field(output, 0, GREP_PATH, &mut line).await?
            && field(output, b'\n', GREP_TEXT * 4, &mut text).await?;
        if !complete {
            return Ok(true);
        }
        let Ok(line) = std::str::from_utf8(&line).unwrap_or_default().parse() else {
            continue;
        };
        let path = String::from_utf8_lossy(&path);
        found.push(Match {
            path: path.strip_prefix(&prefix).unwrap_or(&path).to_owned(),
            line,
            text: String::from_utf8_lossy(&text)
                .chars()
                .take(GREP_TEXT)
                .collect(),
        });
    }
}

async fn field(
    output: &mut (impl AsyncBufRead + Unpin),
    end: u8,
    cap: usize,
    kept: &mut Vec<u8>,
) -> std::io::Result<bool> {
    kept.clear();
    loop {
        let buf = output.fill_buf().await?;
        if buf.is_empty() {
            return Ok(false);
        }
        let (len, ended) = buf
            .iter()
            .position(|&b| b == end)
            .map_or((buf.len(), false), |at| (at, true));
        let room = cap.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..len.min(room)]);
        output.consume(len + usize::from(ended));
        if ended {
            return Ok(true);
        }
    }
}

pub(crate) fn head_branch(repo: &Repository) -> Result<Option<String>, git2::Error> {
    Ok(repo
        .find_reference("HEAD")?
        .symbolic_target()
        .ok()
        .flatten()
        .and_then(|target| target.strip_prefix("refs/heads/"))
        .map(str::to_owned))
}

fn is_hex_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn resolve<'r>(repo: &'r Repository, rev: &Rev) -> Result<Commit<'r>, Error> {
    if is_hex_oid(&rev.0)
        && let Ok(commit) = Oid::from_str(&rev.0)
            .and_then(|oid| repo.find_object(oid, None))
            .and_then(|object| object.peel_to_commit())
    {
        return Ok(commit);
    }
    let qualified = REF_PREFIXES.iter().any(|prefix| rev.0.starts_with(prefix));
    let names = if qualified {
        vec![rev.0.clone()]
    } else {
        REF_PREFIXES
            .map(|prefix| format!("{prefix}{}", rev.0))
            .into()
    };
    names
        .iter()
        .find_map(|name| {
            repo.find_reference(name)
                .and_then(|reference| reference.peel_to_commit())
                .ok()
        })
        .ok_or_else(|| Error::UnknownRev(rev.0.clone()))
}

pub(crate) fn find(
    repo: &Repository,
    root: &Tree<'_>,
    path: &TreePath,
) -> Result<TreeEntry<'static>, Error> {
    let missing = || Error::NoPath(path.0.clone());
    let mut segments = path.0.split('/').peekable();
    let mut tree = root.clone();
    while let Some(segment) = segments.next() {
        let entry = child(&tree, segment).ok_or_else(missing)?;
        if segments.peek().is_none() {
            return Ok(entry);
        }
        if entry.kind() != Some(ObjectType::Tree) {
            return Err(missing());
        }
        tree = repo.find_tree(entry.id())?;
    }
    Err(missing())
}

fn child(tree: &Tree<'_>, name: &str) -> Option<TreeEntry<'static>> {
    if let Some(entry) = tree.get_name(name) {
        return Some(entry.to_owned());
    }
    let mut lossy = tree
        .iter()
        .filter(|entry| String::from_utf8_lossy(entry.name_bytes()) == name);
    match (lossy.next(), lossy.next()) {
        (Some(entry), None) => Some(entry.to_owned()),
        _ => None,
    }
}

fn kind(filemode: i32) -> EntryKind {
    match filemode {
        0o040_000 => EntryKind::Tree,
        0o120_000 => EntryKind::Symlink,
        0o160_000 => EntryKind::Submodule,
        _ => EntryKind::Blob,
    }
}

fn listing(repo: &Repository, tree: &Tree<'_>, dir: &str, commit: String) -> Result<Node, Error> {
    let mut found: Vec<(Entry, Oid)> = tree
        .iter()
        .map(|entry| {
            let name = String::from_utf8_lossy(entry.name_bytes()).into_owned();
            let path = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let entry_kind = kind(entry.filemode());
            (
                Entry {
                    name,
                    path,
                    kind: entry_kind,
                    size: None,
                },
                entry.id(),
            )
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| {
        (a.kind != EntryKind::Tree, &a.name).cmp(&(b.kind != EntryKind::Tree, &b.name))
    });

    let readme = README_NAMES.iter().find_map(|wanted| {
        found.iter().find(|(entry, _)| {
            entry.kind == EntryKind::Blob && entry.name.eq_ignore_ascii_case(wanted)
        })
    });
    let readme = match readme {
        Some((entry, oid)) => match blob(repo, *oid)? {
            (_, Body::Text(text)) => Some((entry.path.clone(), text)),
            _ => None,
        },
        None => None,
    };

    let truncated = found.len() > MAX_ENTRIES;
    found.truncate(MAX_ENTRIES);
    let odb = repo.odb()?;
    let entries = found
        .into_iter()
        .map(|(mut entry, oid)| {
            if matches!(entry.kind, EntryKind::Blob | EntryKind::Symlink) {
                entry.size = Some(odb.read_header(oid)?.0 as u64);
            }
            Ok(entry)
        })
        .collect::<Result<_, git2::Error>>()?;
    Ok(Node::Tree {
        commit,
        entries,
        truncated,
        readme,
    })
}

fn blob(repo: &Repository, oid: Oid) -> Result<(u64, Body), Error> {
    let (size, _) = repo.odb()?.read_header(oid)?;
    if size > MAX_VIEW {
        return Ok((size as u64, Body::Large));
    }
    let blob = repo.find_blob(oid)?;
    let body = match sniff(blob.content(), true) {
        Content::Image(_) => Body::Image,
        Content::Binary => Body::Binary,
        Content::Text => match std::str::from_utf8(blob.content()) {
            Ok(text) => Body::Text(text.to_owned()),
            Err(_) => Body::Binary,
        },
    };
    Ok((size as u64, body))
}

fn sniff(bytes: &[u8], complete: bool) -> Content {
    if let Some(mime) = image_type(bytes) {
        return Content::Image(mime);
    }
    let head = &bytes[..bytes.len().min(SNIFF)];
    if head.contains(&0) {
        return Content::Binary;
    }
    match std::str::from_utf8(head) {
        Ok(_) => Content::Text,
        Err(err) if err.error_len().is_none() && !(complete && head.len() == bytes.len()) => {
            Content::Text
        }
        Err(_) => Content::Binary,
    }
}

fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if matches!(bytes.get(4..12), Some(b"ftypavif" | b"ftypavis")) {
        Some("image/avif")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use git2::FileMode;
    use git2::build::TreeUpdateBuilder;

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    async fn store() -> (tempfile::TempDir, Store, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        (dir, store, path)
    }

    fn commit(path: &Path, branch: &str, files: &[(&str, &[u8], FileMode)]) -> Oid {
        let repo = Repository::open_bare(path).unwrap();
        let empty = repo
            .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
            .unwrap();
        let mut update = TreeUpdateBuilder::new();
        for (name, bytes, mode) in files {
            let oid = match mode {
                FileMode::Commit => Oid::from_str(&"1".repeat(40)).unwrap(),
                _ => repo.blob(bytes).unwrap(),
            };
            update.upsert(*name, oid, *mode);
        }
        let tree = repo
            .find_tree(update.create_updated(&repo, &empty).unwrap())
            .unwrap();
        let who = git2::Signature::now("A", "a@example.com").unwrap();
        repo.commit(
            Some(&format!("refs/heads/{branch}")),
            &who,
            &who,
            "x",
            &tree,
            &[],
        )
        .unwrap()
    }

    fn rev(text: &str) -> Rev {
        Rev::parse(text).unwrap()
    }

    fn at(text: &str) -> TreePath {
        TreePath::parse(text).unwrap()
    }

    fn sample(path: &Path) -> Oid {
        commit(
            path,
            "main",
            &[
                ("README.md", b"# Hello\n", FileMode::Blob),
                ("src/main.rs", b"fn main() {}\n", FileMode::Blob),
                ("logo.png", PNG, FileMode::Blob),
                ("data.bin", b"a\0b", FileMode::Blob),
                ("latin1.txt", b"caf\xe9", FileMode::Blob),
                ("link", b"src/main.rs", FileMode::Link),
                ("vendor", b"", FileMode::Commit),
                ("big.txt", &vec![b'x'; MAX_VIEW + 1], FileMode::Blob),
            ],
        )
    }

    #[test]
    fn revs_are_branch_or_tag_names_or_full_commit_ids() {
        for ok in [
            "main",
            "feature/x",
            "v1.0",
            &"a".repeat(40),
            &"F".repeat(64),
        ] {
            assert_eq!(Rev::parse(ok).unwrap().as_str(), ok);
        }
        for bad in [
            "", "a..b", "a b", "x.lock", "a//b", "/a", "a\0b", "a~1", "HEAD^", "@{0}",
        ] {
            assert_eq!(Rev::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn tree_paths_are_relative_without_dot_segments() {
        for ok in ["", "a", "a/b.c", ".github/ci.yml", "a b/c"] {
            assert_eq!(TreePath::parse(ok).unwrap().as_str(), ok);
        }
        for bad in [
            "/", "/a", "a/", "a//b", ".", "..", "a/../b", "a/./b", "a\0b",
        ] {
            assert_eq!(TreePath::parse(bad), None, "{bad:?}");
        }
    }

    #[tokio::test]
    async fn archive_is_a_tar_of_the_commit_under_workspace() {
        let (_dir, store, path) = store().await;
        let first = commit(&path, "main", &[("README.md", b"hello", FileMode::Blob)]);
        commit(&path, "other", &[("later.txt", b"later", FileMode::Blob)]);
        let sha = Sha::parse(&first.to_string()).unwrap();
        let mut tar = Vec::new();
        store
            .archive("alice", "kibotos", &sha)
            .await
            .unwrap()
            .read_to_end(&mut tar)
            .await
            .unwrap();
        let names: Vec<String> = tar
            .chunks(512)
            .filter(|block| block.starts_with(b"workspace/"))
            .map(|block| {
                let end = block.iter().position(|&b| b == 0).unwrap_or(100);
                String::from_utf8_lossy(&block[..end]).into_owned()
            })
            .collect();
        assert_eq!(names, ["workspace/", "workspace/README.md"]);
        let unknown = Sha::parse(&"1".repeat(40)).unwrap();
        let err = store
            .archive("alice", "kibotos", &unknown)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, Error::UnknownCommit(_)), "{err:?}");
        let short = Sha::parse("abcdef1").unwrap();
        assert!(store.archive("alice", "kibotos", &short).await.is_err());
    }

    #[tokio::test]
    async fn refs_put_the_default_branch_first_and_peel_tags() {
        let (_dir, store, path) = store().await;
        let first = sample(&path);
        let other = commit(&path, "feature/x", &[("a", b"a", FileMode::Blob)]);
        commit(&path, "alpha", &[("b", b"b", FileMode::Blob)]);
        let repo = Repository::open_bare(&path).unwrap();
        let who = git2::Signature::now("A", "a@example.com").unwrap();
        repo.tag(
            "v1",
            &repo.find_object(first, None).unwrap(),
            &who,
            "v1",
            false,
        )
        .unwrap();
        repo.reference("refs/tags/light", other, false, "x")
            .unwrap();
        let tree = repo.find_commit(first).unwrap().tree_id();
        repo.reference("refs/tags/tree-tag", tree, false, "x")
            .unwrap();
        repo.reference("refs/pull/1/head", other, false, "x")
            .unwrap();

        let refs = store.refs("alice", "kibotos").await.unwrap();
        assert_eq!(refs.head.as_deref(), Some("main"));
        let branches: Vec<_> = refs.branches.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(branches, ["main", "alpha", "feature/x"]);
        assert_eq!(refs.branches[0].commit, first.to_string());
        assert_eq!(
            refs.tags,
            [
                Ref {
                    name: "light".into(),
                    commit: other.to_string()
                },
                Ref {
                    name: "v1".into(),
                    commit: first.to_string()
                },
            ]
        );
    }

    #[tokio::test]
    async fn refs_of_an_empty_repo_name_the_unborn_head() {
        let (_dir, store, _path) = store().await;
        let refs = store.refs("alice", "kibotos").await.unwrap();
        assert_eq!(
            refs,
            Refs {
                head: Some("main".into()),
                branches: vec![],
                tags: vec![]
            }
        );
        let err = store.refs("alice", "gone").await.unwrap_err();
        assert!(matches!(err, Error::Missing(_)), "{err:?}");
    }

    #[tokio::test]
    async fn root_lists_folders_first_with_sizes_and_the_readme() {
        let (_dir, store, path) = store().await;
        let id = sample(&path);
        let node = store
            .node("alice", "kibotos", &rev("main"), &at(""))
            .await
            .unwrap();
        let Node::Tree {
            commit,
            entries,
            truncated,
            readme,
        } = node
        else {
            panic!("{node:?}");
        };
        assert_eq!(commit, id.to_string());
        assert!(!truncated);
        assert_eq!(readme, Some(("README.md".into(), "# Hello\n".into())));
        let listed: Vec<_> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind, e.size))
            .collect();
        assert_eq!(
            listed,
            [
                ("src", EntryKind::Tree, None),
                ("README.md", EntryKind::Blob, Some(8)),
                ("big.txt", EntryKind::Blob, Some(MAX_VIEW as u64 + 1)),
                ("data.bin", EntryKind::Blob, Some(3)),
                ("latin1.txt", EntryKind::Blob, Some(4)),
                ("link", EntryKind::Symlink, Some(11)),
                ("logo.png", EntryKind::Blob, Some(PNG.len() as u64)),
                ("vendor", EntryKind::Submodule, None),
            ]
        );
    }

    #[tokio::test]
    async fn nested_trees_carry_full_paths_and_their_own_readme() {
        let (_dir, store, path) = store().await;
        commit(
            &path,
            "main",
            &[
                ("docs/guide/readme.markdown", b"guide", FileMode::Blob),
                ("docs/guide/a.md", b"a", FileMode::Blob),
            ],
        );
        let node = store
            .node("alice", "kibotos", &rev("main"), &at("docs/guide"))
            .await
            .unwrap();
        let Node::Tree {
            entries, readme, ..
        } = node
        else {
            panic!("{node:?}");
        };
        assert_eq!(entries[0].path, "docs/guide/a.md");
        assert_eq!(
            readme,
            Some(("docs/guide/readme.markdown".into(), "guide".into()))
        );
    }

    #[tokio::test]
    async fn blobs_are_text_image_binary_or_large() {
        let (_dir, store, path) = store().await;
        sample(&path);
        let body = |file: &'static str| {
            let store = store.clone();
            async move {
                match store
                    .node("alice", "kibotos", &rev("main"), &at(file))
                    .await
                    .unwrap()
                {
                    Node::Blob { body, .. } => body,
                    tree @ Node::Tree { .. } => panic!("{tree:?}"),
                }
            }
        };
        assert_eq!(
            body("src/main.rs").await,
            Body::Text("fn main() {}\n".into())
        );
        assert_eq!(body("link").await, Body::Text("src/main.rs".into()));
        assert_eq!(body("logo.png").await, Body::Image);
        assert_eq!(body("data.bin").await, Body::Binary);
        assert_eq!(body("latin1.txt").await, Body::Binary);
        assert_eq!(body("big.txt").await, Body::Large);
    }

    #[tokio::test]
    async fn revs_resolve_by_branch_tag_or_commit() {
        let (_dir, store, path) = store().await;
        let main = sample(&path);
        let feature = commit(&path, "feature/x", &[("f", b"f", FileMode::Blob)]);
        let repo = Repository::open_bare(&path).unwrap();
        let who = git2::Signature::now("A", "a@example.com").unwrap();
        let tag = repo
            .tag(
                "v1",
                &repo.find_object(feature, None).unwrap(),
                &who,
                "v1",
                false,
            )
            .unwrap();
        for (name, want) in [
            ("feature/x", feature),
            ("v1", feature),
            (&main.to_string(), main),
            (&tag.to_string(), feature),
        ] {
            let node = store
                .node("alice", "kibotos", &rev(name), &at(""))
                .await
                .unwrap();
            assert!(
                matches!(&node, Node::Tree { commit, .. } if *commit == want.to_string()),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn full_ref_names_reach_a_tag_that_shares_a_branch_name() {
        let (_dir, store, path) = store().await;
        let tagged = commit(&path, "main", &[("file.txt", b"tagged", FileMode::Blob)]);
        let branch = commit(&path, "v1", &[("file.txt", b"branch", FileMode::Blob)]);
        let repo = Repository::open_bare(&path).unwrap();
        repo.reference("refs/tags/v1", tagged, false, "x").unwrap();
        for (name, want) in [
            ("v1", branch),
            ("refs/heads/v1", branch),
            ("refs/tags/v1", tagged),
        ] {
            let node = store
                .node("alice", "kibotos", &rev(name), &at(""))
                .await
                .unwrap();
            assert!(
                matches!(&node, Node::Tree { commit, .. } if *commit == want.to_string()),
                "{name}"
            );
        }
        for name in [
            "refs/tags/main",
            "refs/heads/refs/tags/v1",
            "refs/pull/1/head",
        ] {
            let err = store.node("alice", "kibotos", &rev(name), &at("")).await;
            assert!(matches!(err, Err(Error::UnknownRev(_))), "{name}: {err:?}");
        }
    }

    #[tokio::test]
    async fn unknown_revs_and_paths_are_told_apart() {
        let (_dir, store, path) = store().await;
        let empty = store.node("alice", "kibotos", &rev("main"), &at("")).await;
        assert!(
            matches!(empty, Err(Error::UnknownRev(_))),
            "unborn main: {empty:?}"
        );
        sample(&path);
        for (name, file) in [("nope", ""), (&"0".repeat(40), "")] {
            let err = store.node("alice", "kibotos", &rev(name), &at(file)).await;
            assert!(matches!(err, Err(Error::UnknownRev(_))), "{name}: {err:?}");
        }
        for file in ["missing", "src/missing", "README.md/x", "vendor"] {
            let err = store
                .node("alice", "kibotos", &rev("main"), &at(file))
                .await;
            assert!(matches!(err, Err(Error::NoPath(_))), "{file}: {err:?}");
        }
        let err = store.node("alice", "gone", &rev("main"), &at("")).await;
        assert!(matches!(err, Err(Error::Missing(_))), "{err:?}");
    }

    #[tokio::test]
    async fn names_that_are_not_utf8_open_by_their_listed_path() {
        let (_dir, store, path) = store().await;
        let repo = Repository::open_bare(&path).unwrap();
        let blob = |bytes: &[u8]| repo.blob(bytes).unwrap();
        let mut dir = repo.treebuilder(None).unwrap();
        dir.insert(
            OsStr::from_bytes(b"caf\xe9.txt"),
            blob(b"bonjour\n"),
            0o100_644,
        )
        .unwrap();
        let dir = dir.write().unwrap();
        let mut root = repo.treebuilder(None).unwrap();
        root.insert(OsStr::from_bytes(b"d\xe9j\xe0"), dir, 0o040_000)
            .unwrap();
        root.insert(OsStr::from_bytes(b"x\xe8"), blob(b"one"), 0o100_644)
            .unwrap();
        root.insert(OsStr::from_bytes(b"x\xe9"), blob(b"two"), 0o100_644)
            .unwrap();
        let tree = repo.find_tree(root.write().unwrap()).unwrap();
        let who = git2::Signature::now("A", "a@example.com").unwrap();
        repo.commit(Some("refs/heads/main"), &who, &who, "x", &tree, &[])
            .unwrap();

        let Node::Tree { entries, .. } = store
            .node("alice", "kibotos", &rev("main"), &at(""))
            .await
            .unwrap()
        else {
            panic!("root is a tree");
        };
        let Node::Tree { entries, .. } = store
            .node("alice", "kibotos", &rev("main"), &at(&entries[0].path))
            .await
            .unwrap()
        else {
            panic!("{} is a tree", entries[0].path);
        };
        let listed = at(&entries[0].path);
        assert_eq!(listed.as_str(), "d\u{fffd}j\u{fffd}/caf\u{fffd}.txt");
        let node = store
            .node("alice", "kibotos", &rev("main"), &listed)
            .await
            .unwrap();
        assert!(matches!(&node, Node::Blob { size: 8, .. }), "{node:?}");
        let (_, bytes) = read(&store, listed.as_str()).await;
        assert_eq!(bytes, b"bonjour\n");

        let twins = store
            .node("alice", "kibotos", &rev("main"), &at("x\u{fffd}"))
            .await;
        assert!(
            matches!(twins, Err(Error::NoPath(_))),
            "two names read the same, so neither is guessed: {twins:?}"
        );
    }

    #[tokio::test]
    async fn listings_stop_at_two_thousand_entries() {
        let (_dir, store, path) = store().await;
        let names: Vec<String> = (0..=MAX_ENTRIES).map(|n| format!("f{n:05}")).collect();
        let files: Vec<(&str, &[u8], FileMode)> = names
            .iter()
            .map(|name| (name.as_str(), &b"x"[..], FileMode::Blob))
            .collect();
        commit(&path, "main", &files);
        let node = store
            .node("alice", "kibotos", &rev("main"), &at(""))
            .await
            .unwrap();
        let Node::Tree {
            entries, truncated, ..
        } = node
        else {
            panic!("{node:?}");
        };
        assert!(truncated);
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries.last().unwrap().name, "f01999");
    }

    async fn read(store: &Store, file: &str) -> (Raw, Vec<u8>) {
        let mut raw = store
            .raw("alice", "kibotos", &rev("main"), &at(file))
            .await
            .unwrap();
        let mut bytes = Vec::new();
        raw.read_to_end(&mut bytes).await.unwrap();
        (raw, bytes)
    }

    #[tokio::test]
    async fn raw_streams_the_exact_bytes_and_sniffs_the_type() {
        let (_dir, store, path) = store().await;
        let mut long = "é".repeat(SNIFF);
        long.push('\n');
        commit(
            &path,
            "main",
            &[
                ("long.txt", long.as_bytes(), FileMode::Blob),
                ("logo.png", PNG, FileMode::Blob),
                ("data.bin", b"a\0b", FileMode::Blob),
                ("page.html", b"<script>alert(1)</script>", FileMode::Blob),
                ("cut.txt", b"caf\xc3", FileMode::Blob),
            ],
        );
        let (raw, bytes) = read(&store, "long.txt").await;
        assert_eq!((raw.content, raw.size), (Content::Text, long.len() as u64));
        assert_eq!(bytes, long.as_bytes());
        let (raw, bytes) = read(&store, "logo.png").await;
        assert_eq!(
            (raw.content, bytes.as_slice()),
            (Content::Image("image/png"), PNG)
        );
        assert_eq!(read(&store, "data.bin").await.0.content, Content::Binary);
        assert_eq!(read(&store, "page.html").await.0.content, Content::Text);
        assert_eq!(read(&store, "cut.txt").await.0.content, Content::Binary);
    }

    #[tokio::test]
    async fn raw_refuses_trees_and_missing_files() {
        let (_dir, store, path) = store().await;
        sample(&path);
        for file in ["", "src", "vendor", "nope"] {
            let err = store
                .raw("alice", "kibotos", &rev("main"), &at(file))
                .await
                .err();
            assert!(matches!(err, Some(Error::NoPath(_))), "{file}: {err:?}");
        }
    }

    #[test]
    fn image_types_come_from_magic_bytes() {
        let riff = b"RIFF\0\0\0\0WEBPVP8 ";
        let avif = b"\0\0\0\x1cftypavif";
        for (bytes, mime) in [
            (PNG, "image/png"),
            (&[0xff, 0xd8, 0xff, 0xe0][..], "image/jpeg"),
            (b"GIF89a..", "image/gif"),
            (riff, "image/webp"),
            (avif, "image/avif"),
        ] {
            assert_eq!(sniff(bytes, true), Content::Image(mime), "{mime}");
        }
        assert_eq!(
            sniff(b"<svg xmlns='http://www.w3.org/2000/svg'/>", true),
            Content::Text
        );
        assert_eq!(sniff(b"", true), Content::Text);
    }

    #[tokio::test]
    async fn grep_finds_fixed_strings_case_blind_and_skips_binaries() {
        let (_dir, store, path) = store().await;
        let tip = commit(
            &path,
            "main",
            &[
                (
                    "README.md",
                    b"Hello Zebra\nnothing\nzebra again\n",
                    FileMode::Blob,
                ),
                ("dir/odd name.txt", b"a.*b zebra\n", FileMode::Blob),
                ("image.bin", b"zebra\0\x01\x02", FileMode::Blob),
            ],
        );
        let sha = Sha::parse(&tip.to_string()).unwrap();
        let (found, cut) = store.grep("alice", "kibotos", &sha, "ZEBRA").await.unwrap();
        assert!(!cut);
        assert_eq!(
            found,
            [
                Match {
                    path: "README.md".into(),
                    line: 1,
                    text: "Hello Zebra".into()
                },
                Match {
                    path: "README.md".into(),
                    line: 3,
                    text: "zebra again".into()
                },
                Match {
                    path: "dir/odd name.txt".into(),
                    line: 1,
                    text: "a.*b zebra".into()
                },
            ]
        );
        let (literal, _) = store.grep("alice", "kibotos", &sha, "a.*b").await.unwrap();
        assert_eq!(
            literal.len(),
            1,
            "the query is a fixed string, not a pattern"
        );
        assert_eq!(
            store
                .grep("alice", "kibotos", &sha, "--version")
                .await
                .unwrap(),
            (Vec::new(), false),
            "a query never becomes an option"
        );
        assert!(matches!(
            store.grep("alice", "gone", &sha, "x").await,
            Err(Error::Missing(_))
        ));
    }

    async fn parsed(output: &[u8]) -> (Vec<Match>, bool) {
        let mut found = Vec::new();
        let cut = matches(&mut &output[..], "abc", &mut found).await.unwrap();
        (found, cut)
    }

    fn records(range: std::ops::RangeInclusive<u32>) -> Vec<u8> {
        range
            .flat_map(|n| format!("abc:f\0{n}\0line {n}\n").into_bytes())
            .collect()
    }

    #[tokio::test]
    async fn grep_output_stops_at_a_hundred_matches_and_says_it_was_cut() {
        let (found, cut) = parsed(&records(1..=150)).await;
        assert_eq!(found.len(), 100);
        assert_eq!(found[0].path, "f");
        assert_eq!(found[99].text, "line 100");
        assert!(cut);
        let (found, cut) = parsed(&records(1..=100)).await;
        assert_eq!(
            (found.len(), cut),
            (100, false),
            "exactly a hundred is whole"
        );
        assert_eq!(
            parsed(b"abc:f\0").await,
            (Vec::new(), true),
            "a cut record is dropped"
        );
    }

    #[tokio::test]
    async fn one_long_matching_line_does_not_hide_the_matches_after_it() {
        let mut output = b"abc:big.txt\x001\0zebra ".to_vec();
        output.extend(std::iter::repeat_n(b'x', 2_000_000));
        output.push(b'\n');
        output.extend(records(1..=300));
        let (found, cut) = parsed(&output).await;
        assert_eq!(found.len(), 100);
        assert!(cut);
        assert_eq!(found[0].path, "big.txt");
        assert_eq!(found[0].text.chars().count(), GREP_TEXT);
        assert_eq!(found[1].text, "line 1");
    }
}
