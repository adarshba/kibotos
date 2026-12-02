use std::cmp::Reverse;

use git2::{ErrorClass, ErrorCode, Oid, Reference, Repository, Signature, Sort};
use serde::Serialize;
use time::{OffsetDateTime, UtcOffset};
use tokio::task;
use utoipa::ToSchema;

use crate::browse::{find, head_branch, resolve};
use crate::diff::{self, Diff};
use crate::{Error, Rev, Store, TreePath, has_no_refs, lossy, open};

const PAGE: usize = 50;
const SHORT: usize = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sha(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub empty: bool,
    pub branches: usize,
    pub tags: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Person {
    pub name: String,
    pub email: String,
    #[serde(with = "time::serde::rfc3339")]
    pub time: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CommitSummary {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub author: Person,
    pub committer: Person,
    pub parents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub summary: CommitSummary,
    pub body: String,
    pub diff: Diff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Log {
    pub commits: Listing<CommitSummary>,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Branch {
    pub name: String,
    pub default: bool,
    pub commit: CommitSummary,
    #[schema(required = true)]
    pub divergence: Option<Divergence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Tag {
    pub name: String,
    pub commit: CommitSummary,
    #[schema(required = true)]
    pub annotation: Option<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Annotation {
    pub message: String,
    #[schema(required = true)]
    pub tagger: Option<Person>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Divergence {
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub base: String,
    pub head: String,
    pub merge_base: Option<String>,
    pub divergence: Divergence,
}

impl Sha {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let valid =
            (SHORT..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit());
        valid.then(|| Self(text.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn of(oid: Oid) -> Self {
        Self(oid.to_string())
    }

    pub(crate) fn oid(&self) -> Result<Oid, Error> {
        if !matches!(self.0.len(), 40 | 64) {
            return Err(Error::UnknownCommit(self.0.clone()));
        }
        Ok(Oid::from_str(&self.0)?)
    }
}

impl Store {
    pub async fn stats(&self, owner: &str, name: &str) -> Result<Stats, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            Ok(Stats {
                empty: has_no_refs(&repo)?,
                branches: peeled(&repo, "refs/heads/")?.len(),
                tags: peeled(&repo, "refs/tags/")?.len(),
            })
        })
        .await?
    }

    pub async fn log(
        &self,
        owner: &str,
        name: &str,
        rev: &Rev,
        path: &TreePath,
        page: usize,
    ) -> Result<Log, Error> {
        let git_dir = self.path(owner, name)?;
        let (rev, path) = (rev.clone(), path.clone());
        task::spawn_blocking(move || {
            let repo = open(&git_dir)?;
            let tip = resolve(&repo, &rev)?;
            let exists = path.as_str().is_empty() || entry(&repo, &tip.tree()?, &path)?.is_some();
            let mut walk = repo.revwalk()?;
            walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
            walk.push(tip.id())?;
            let mut skip = page.saturating_sub(1).saturating_mul(PAGE);
            let mut items = Vec::new();
            for oid in walk {
                let commit = repo.find_commit(oid?)?;
                if !path.as_str().is_empty() && !touches(&repo, &commit, &path)? {
                    continue;
                }
                if skip > 0 {
                    skip -= 1;
                } else if items.len() == PAGE {
                    return Ok(Log {
                        commits: Listing { items, more: true },
                        exists,
                    });
                } else {
                    items.push(summarize(&commit));
                }
            }
            Ok(Log {
                commits: Listing { items, more: false },
                exists,
            })
        })
        .await?
    }

    pub async fn commit(&self, owner: &str, name: &str, sha: &Sha) -> Result<Commit, Error> {
        let git_dir = self.path(owner, name)?;
        let sha = sha.clone();
        task::spawn_blocking(move || {
            let repo = open(&git_dir)?;
            let commit = lookup(&repo, &sha)?;
            let parent = match commit.parent_count() {
                0 => None,
                _ => Some(commit.parent(0)?.tree()?),
            };
            Ok(Commit {
                summary: summarize(&commit),
                body: lossy(commit.body_bytes()),
                diff: diff::between(&repo, parent.as_ref(), &commit.tree()?)?,
            })
        })
        .await?
    }

    pub async fn branches(
        &self,
        owner: &str,
        name: &str,
        page: usize,
    ) -> Result<Listing<Branch>, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let head = head_branch(&repo)?;
            let mut found = peeled(&repo, "refs/heads/")?;
            found.sort_by(|(a, _, x), (b, _, y)| {
                let key = |name: &String, commit: &git2::Commit<'_>| {
                    (
                        head.as_ref() != Some(name),
                        Reverse(commit.time().seconds()),
                    )
                };
                (key(a, x), a).cmp(&(key(b, y), b))
            });
            let base = found
                .first()
                .filter(|(name, _, _)| head.as_ref() == Some(name))
                .map(|(_, _, commit)| commit.id());
            let (found, more) = slice(found, page);
            let items = found
                .into_iter()
                .map(|(name, _, commit)| {
                    let default = head.as_ref() == Some(&name);
                    let divergence = match base {
                        Some(base) if !default => Some(divergence(&repo, commit.id(), base)?),
                        _ => None,
                    };
                    Ok(Branch {
                        name,
                        default,
                        commit: summarize(&commit),
                        divergence,
                    })
                })
                .collect::<Result<_, Error>>()?;
            Ok(Listing { items, more })
        })
        .await?
    }

    pub async fn tags(&self, owner: &str, name: &str, page: usize) -> Result<Listing<Tag>, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let mut found = peeled(&repo, "refs/tags/")?;
            found.sort_by(|(a, _, x), (b, _, y)| {
                (Reverse(x.time().seconds()), a).cmp(&(Reverse(y.time().seconds()), b))
            });
            let (found, more) = slice(found, page);
            let items = found
                .into_iter()
                .map(|(name, reference, commit)| {
                    let annotation = reference
                        .target()
                        .and_then(|id| repo.find_tag(id).ok())
                        .map(|tag| Annotation {
                            message: lossy(tag.message_bytes()).trim_end().to_owned(),
                            tagger: tag.tagger().as_ref().map(person),
                        });
                    Tag {
                        name,
                        commit: summarize(&commit),
                        annotation,
                    }
                })
                .collect();
            Ok(Listing { items, more })
        })
        .await?
    }

    pub async fn compare(
        &self,
        owner: &str,
        name: &str,
        base: &Rev,
        head: &Rev,
    ) -> Result<Comparison, Error> {
        let path = self.path(owner, name)?;
        let (base, head) = (base.clone(), head.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let base = resolve(&repo, &base)?.id();
            let head = resolve(&repo, &head)?.id();
            let merge_base = match repo.merge_base(base, head) {
                Ok(oid) => Some(oid.to_string()),
                Err(err) if err.code() == ErrorCode::NotFound => None,
                Err(err) => return Err(err.into()),
            };
            Ok(Comparison {
                base: base.to_string(),
                head: head.to_string(),
                merge_base,
                divergence: divergence(&repo, head, base)?,
            })
        })
        .await?
    }

    pub async fn diff(
        &self,
        owner: &str,
        name: &str,
        from: Option<&Rev>,
        to: &Rev,
    ) -> Result<Diff, Error> {
        let path = self.path(owner, name)?;
        let (from, to) = (from.cloned(), to.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let old = from
                .map(|rev| Ok::<_, Error>(resolve(&repo, &rev)?.tree()?))
                .transpose()?;
            let new = resolve(&repo, &to)?.tree()?;
            diff::between(&repo, old.as_ref(), &new)
        })
        .await?
    }
}

fn lookup<'r>(repo: &'r Repository, sha: &Sha) -> Result<git2::Commit<'r>, Error> {
    let unknown = || Error::UnknownCommit(sha.0.clone());
    let object = match repo.find_object_by_prefix(&sha.0, None) {
        Err(err)
            if matches!(err.code(), ErrorCode::NotFound | ErrorCode::Ambiguous)
                || err.class() == ErrorClass::Invalid =>
        {
            return Err(unknown());
        }
        found => found?,
    };
    match object.peel_to_commit() {
        Err(err) if matches!(err.code(), ErrorCode::InvalidSpec | ErrorCode::Peel) => {
            Err(unknown())
        }
        peeled => Ok(peeled?),
    }
}

fn touches(repo: &Repository, commit: &git2::Commit<'_>, path: &TreePath) -> Result<bool, Error> {
    let here = entry(repo, &commit.tree()?, path)?;
    if commit.parent_count() == 0 {
        return Ok(here.is_some());
    }
    for parent in commit.parents() {
        if entry(repo, &parent.tree()?, path)? == here {
            return Ok(false);
        }
    }
    Ok(true)
}

fn entry(
    repo: &Repository,
    tree: &git2::Tree<'_>,
    path: &TreePath,
) -> Result<Option<(Oid, i32)>, Error> {
    match find(repo, tree, path) {
        Ok(entry) => Ok(Some((entry.id(), entry.filemode()))),
        Err(Error::NoPath(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

fn peeled<'r>(
    repo: &'r Repository,
    prefix: &str,
) -> Result<Vec<(String, Reference<'r>, git2::Commit<'r>)>, Error> {
    let mut found = Vec::new();
    for reference in repo.references()? {
        let reference = reference?;
        let Some(name) = reference
            .name()
            .ok()
            .and_then(|full| full.strip_prefix(prefix))
            .map(str::to_owned)
        else {
            continue;
        };
        if let Ok(commit) = reference.peel_to_commit() {
            found.push((name, reference, commit));
        }
    }
    Ok(found)
}

fn slice<T>(items: Vec<T>, page: usize) -> (Vec<T>, bool) {
    let start = page.saturating_sub(1).saturating_mul(PAGE);
    let more = items.len() > start.saturating_add(PAGE);
    (items.into_iter().skip(start).take(PAGE).collect(), more)
}

fn divergence(repo: &Repository, head: Oid, base: Oid) -> Result<Divergence, Error> {
    let (ahead, behind) = repo.graph_ahead_behind(head, base)?;
    Ok(Divergence { ahead, behind })
}

pub(crate) fn summarize(commit: &git2::Commit<'_>) -> CommitSummary {
    let sha = commit.id().to_string();
    CommitSummary {
        short: sha[..SHORT].to_owned(),
        subject: lossy(commit.summary_bytes()),
        author: person(&commit.author()),
        committer: person(&commit.committer()),
        parents: commit.parent_ids().map(|id| id.to_string()).collect(),
        sha,
    }
}

fn person(signature: &Signature<'_>) -> Person {
    Person {
        name: lossy(Some(signature.name_bytes())),
        email: lossy(Some(signature.email_bytes())),
        time: when(signature.when()),
    }
}

pub(crate) fn when(time: git2::Time) -> OffsetDateTime {
    let offset = UtcOffset::from_whole_seconds(time.offset_minutes().saturating_mul(60))
        .ok()
        .filter(|offset| offset.whole_hours().abs() < 24)
        .unwrap_or(UtcOffset::UTC);
    OffsetDateTime::from_unix_timestamp(time.seconds())
        .ok()
        .and_then(|at| at.checked_to_offset(offset))
        .filter(|at| (0..=9999).contains(&at.year()))
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use git2::{FileMode, ObjectType, Time};

    use super::*;
    use crate::testing::Change::{Drop, Mode, Put};
    use crate::testing::Sandbox;
    use crate::{FileDiff, Status};

    fn rev(text: &str) -> Rev {
        Rev::parse(text).unwrap()
    }

    fn ids(oids: &[Oid]) -> Vec<String> {
        oids.iter().map(Oid::to_string).collect()
    }

    async fn log(sandbox: &Sandbox, from: &str, path: &str, page: usize) -> (Vec<String>, bool) {
        let listing = sandbox
            .store
            .log(
                "alice",
                "kibotos",
                &rev(from),
                &TreePath::parse(path).unwrap(),
                page,
            )
            .await
            .unwrap()
            .commits;
        let shas = listing.items.into_iter().map(|commit| commit.sha).collect();
        (shas, listing.more)
    }

    async fn show(sandbox: &Sandbox, sha: &str) -> Result<Commit, Error> {
        sandbox
            .store
            .commit("alice", "kibotos", &Sha::parse(sha).unwrap())
            .await
    }

    fn paths(files: &[FileDiff]) -> Vec<(&str, Status)> {
        files
            .iter()
            .map(|file| (file.path.as_str(), file.status))
            .collect()
    }

    #[test]
    fn shas_are_seven_to_sixty_four_hex_chars_lowercased() {
        for (text, want) in [
            ("abcdef0", "abcdef0"),
            ("ABCDEF0", "abcdef0"),
            (&"a".repeat(40), &"a".repeat(40)),
            (&"F".repeat(64), &"f".repeat(64)),
        ] {
            assert_eq!(Sha::parse(text).unwrap().as_str(), want);
        }
        for bad in [
            "",
            "abcdef",
            "abcdefg",
            &"a".repeat(65),
            "HEAD~1",
            "abc def0",
            "@{-1}",
        ] {
            assert_eq!(Sha::parse(bad), None, "{bad:?}");
        }
    }

    #[tokio::test]
    async fn log_lists_children_before_parents_even_with_skewed_clocks() {
        let sandbox = Sandbox::new().await;
        let root = sandbox.commit("main", &[], &[Put("a", b"1")], 1_000, "root");
        let child = sandbox.commit("main", &[root], &[Put("a", b"2")], 500, "child");
        let side = sandbox.commit("side", &[root], &[Put("b", b"1")], 3_000, "side");
        let merge = sandbox.commit("main", &[child, side], &[Put("b", b"1")], 400, "merge");

        let (shas, more) = log(&sandbox, "main", "", 1).await;
        assert_eq!(shas, ids(&[merge, side, child, root]));
        assert!(!more);
        assert_eq!(log(&sandbox, "side", "", 1).await.0, ids(&[side, root]));
    }

    #[tokio::test]
    async fn log_pages_fifty_at_a_time() {
        let sandbox = Sandbox::new().await;
        let mut commits = Vec::new();
        for n in 0..120 {
            let parents: Vec<Oid> = commits.last().copied().into_iter().collect();
            let content = n.to_string();
            commits.push(sandbox.commit(
                "main",
                &parents,
                &[Put("n.txt", content.as_bytes())],
                n,
                "n",
            ));
        }
        commits.reverse();
        assert_eq!(
            log(&sandbox, "main", "", 1).await,
            (ids(&commits[..50]), true)
        );
        assert_eq!(
            log(&sandbox, "main", "", 2).await,
            (ids(&commits[50..100]), true)
        );
        assert_eq!(
            log(&sandbox, "main", "", 3).await,
            (ids(&commits[100..]), false)
        );
        assert_eq!(log(&sandbox, "main", "", 4).await, (vec![], false));
        assert_eq!(log(&sandbox, "main", "", usize::MAX).await, (vec![], false));
    }

    #[tokio::test]
    async fn log_filters_by_file_or_folder() {
        let sandbox = Sandbox::new().await;
        let added = sandbox.commit(
            "main",
            &[],
            &[
                Put("a.txt", b"a"),
                Put("docs/x.md", b"x"),
                Put("docs/keep.md", b"k"),
            ],
            1,
            "add",
        );
        let other = sandbox.commit("main", &[added], &[Put("b.txt", b"b")], 2, "b");
        let edited = sandbox.commit("main", &[other], &[Put("docs/x.md", b"y")], 3, "edit");
        let chmod = sandbox.commit(
            "main",
            &[edited],
            &[Mode("a.txt", b"a", FileMode::BlobExecutable)],
            4,
            "chmod",
        );
        let removed = sandbox.commit("main", &[chmod], &[Drop("docs/x.md")], 5, "rm");

        for (path, want) in [
            ("a.txt", vec![chmod, added]),
            ("b.txt", vec![other]),
            ("docs", vec![removed, edited, added]),
            ("docs/x.md", vec![removed, edited, added]),
            ("docs/keep.md", vec![added]),
            ("nope", vec![]),
            ("", vec![removed, chmod, edited, other, added]),
        ] {
            assert_eq!(log(&sandbox, "main", path, 1).await.0, ids(&want), "{path}");
        }
        for (path, exists) in [
            ("docs/x.md", false),
            ("nope", false),
            ("docs", true),
            ("", true),
        ] {
            let log = sandbox
                .store
                .log(
                    "alice",
                    "kibotos",
                    &rev("main"),
                    &TreePath::parse(path).unwrap(),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(log.exists, exists, "{path}");
        }
    }

    #[tokio::test]
    async fn merges_join_path_history_only_when_they_differ_from_every_parent() {
        let sandbox = Sandbox::new().await;
        let base = sandbox.commit(
            "main",
            &[],
            &[Put("f", b"base\n"), Put("g", b"g\n")],
            1,
            "base",
        );
        let ours = sandbox.commit("main", &[base], &[Put("f", b"ours\n")], 2, "ours");
        let theirs = sandbox.commit("feature", &[base], &[Put("f", b"theirs\n")], 3, "theirs");
        let resolved = sandbox.commit(
            "main",
            &[ours, theirs],
            &[Put("f", b"both\n")],
            4,
            "resolve the conflict",
        );
        let other = sandbox.commit("topic", &[resolved], &[Put("g", b"g2\n")], 5, "g");
        let clean = sandbox.commit("main", &[resolved, other], &[Put("g", b"g2\n")], 6, "merge");

        assert_eq!(
            log(&sandbox, "main", "f", 1).await.0,
            ids(&[resolved, theirs, ours, base])
        );
        assert_eq!(log(&sandbox, "main", "g", 1).await.0, ids(&[other, base]));
        assert_eq!(
            log(&sandbox, "main", "", 1).await.0,
            ids(&[clean, other, resolved, theirs, ours, base])
        );

        let merge = show(&sandbox, &clean.to_string()).await.unwrap();
        assert_eq!(merge.summary.parents, ids(&[resolved, other]));
        assert_eq!(
            paths(&merge.diff.files),
            [("g", Status::Modified)],
            "against the first parent"
        );
        let root = show(&sandbox, &base.to_string()).await.unwrap();
        assert_eq!(
            paths(&root.diff.files),
            [("f", Status::Added), ("g", Status::Added)],
            "against the empty tree"
        );
        assert_eq!(root.summary.parents, Vec::<String>::new());
    }

    #[tokio::test]
    async fn log_needs_a_born_ref() {
        let sandbox = Sandbox::new().await;
        let path = TreePath::parse("").unwrap();
        let unborn = sandbox
            .store
            .log("alice", "kibotos", &rev("main"), &path, 1)
            .await;
        assert!(matches!(unborn, Err(Error::UnknownRev(_))), "{unborn:?}");
        sandbox.commit("main", &[], &[Put("a", b"a")], 1, "a");
        let unknown = sandbox
            .store
            .log("alice", "kibotos", &rev("nope"), &path, 1)
            .await;
        assert!(matches!(unknown, Err(Error::UnknownRev(_))), "{unknown:?}");
        let missing = sandbox
            .store
            .log("alice", "gone", &rev("main"), &path, 1)
            .await;
        assert!(matches!(missing, Err(Error::Missing(_))), "{missing:?}");
    }

    #[tokio::test]
    async fn commits_resolve_by_unique_prefix_and_peel_tags() {
        let sandbox = Sandbox::new().await;
        let id = sandbox.commit("main", &[], &[Put("a", b"a")], 1, "a");
        let repo = &sandbox.repo;
        let who = Signature::new("T", "t@example.com", &Time::new(1, 0)).unwrap();
        let tag = repo
            .tag(
                "v1",
                &repo.find_object(id, None).unwrap(),
                &who,
                "v1",
                false,
            )
            .unwrap();
        let full = id.to_string();
        for text in [&full[..7], &full.to_uppercase(), &full, &tag.to_string()] {
            let commit = show(&sandbox, text).await.unwrap();
            assert_eq!(commit.summary.sha, full, "{text}");
        }

        let mut seen = HashMap::new();
        let twins = (0u32..)
            .find_map(|n| {
                let bytes = n.to_string();
                let oid = Oid::hash_object(ObjectType::Blob, bytes.as_bytes()).unwrap();
                seen.insert(oid.to_string()[..7].to_owned(), bytes.clone())
                    .map(|twin| (twin, bytes))
            })
            .unwrap();
        let prefix = repo.blob(twins.0.as_bytes()).unwrap().to_string()[..7].to_owned();
        assert_eq!(
            repo.blob(twins.1.as_bytes()).unwrap().to_string()[..7],
            prefix
        );
        let blob = repo.blob(b"just a blob").unwrap();
        let tree = repo.find_commit(id).unwrap().tree_id();
        for text in [
            prefix,
            "0000000".to_owned(),
            blob.to_string(),
            tree.to_string(),
            format!("{full}0"),
            format!("{full}{}", "0".repeat(24)),
        ] {
            let err = show(&sandbox, &text).await;
            assert!(
                matches!(err, Err(Error::UnknownCommit(_))),
                "{text}: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn commits_carry_message_people_and_their_own_offsets() {
        let sandbox = Sandbox::new().await;
        let repo = &sandbox.repo;
        let author =
            Signature::new("Ann", "ann@example.com", &Time::new(1_700_000_000, 330)).unwrap();
        let committer =
            Signature::new("Cid", "cid@example.com", &Time::new(1_700_000_100, -480)).unwrap();
        let tree = repo
            .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
            .unwrap();
        let id = repo
            .commit(
                Some("refs/heads/main"),
                &author,
                &committer,
                "Subject line\nwraps here\n\nBody one.\n<b>two</b>\n\n",
                &tree,
                &[],
            )
            .unwrap();

        let commit = show(&sandbox, &id.to_string()).await.unwrap();
        let summary = &commit.summary;
        assert_eq!(summary.short, id.to_string()[..7]);
        assert_eq!(summary.subject, "Subject line wraps here");
        assert_eq!(commit.body, "Body one.\n<b>two</b>");
        assert_eq!(
            (summary.author.name.as_str(), summary.author.email.as_str()),
            ("Ann", "ann@example.com")
        );
        assert_eq!(summary.author.time.unix_timestamp(), 1_700_000_000);
        assert_eq!(
            summary.author.time.offset(),
            UtcOffset::from_hms(5, 30, 0).unwrap()
        );
        assert_eq!(summary.committer.name, "Cid");
        assert_eq!(
            summary.committer.time.offset(),
            UtcOffset::from_hms(-8, 0, 0).unwrap()
        );
        assert_eq!(commit.diff.files, []);
        assert_eq!(commit.diff.changed, 0);
    }

    #[tokio::test]
    async fn bad_utf8_in_people_and_messages_is_replaced() {
        let sandbox = Sandbox::new().await;
        let repo = &sandbox.repo;
        let tree = repo.treebuilder(None).unwrap().write().unwrap();
        let raw = format!(
            "tree {tree}\nauthor Caf\u{fffd} <a@example.com> 1 +0000\ncommitter C <c@example.com> 1 +0000\n\n"
        );
        let mut raw = raw.replace('\u{fffd}', "\u{1}").into_bytes();
        let at = raw.iter().position(|b| *b == 1).unwrap();
        raw[at] = 0xe9;
        raw.extend_from_slice(b"caf\xe9\n");
        let id = repo.odb().unwrap().write(ObjectType::Commit, &raw).unwrap();

        let commit = show(&sandbox, &id.to_string()).await.unwrap();
        assert_eq!(commit.summary.author.name, "Caf\u{fffd}");
        assert_eq!(commit.summary.subject, "caf\u{fffd}");
    }

    #[test]
    fn times_out_of_range_fall_back_to_the_epoch_and_odd_offsets_to_utc() {
        assert_eq!(when(Time::new(i64::MAX, 0)), OffsetDateTime::UNIX_EPOCH);
        assert_eq!(
            when(Time::new(-100_000_000_000, 0)),
            OffsetDateTime::UNIX_EPOCH
        );
        let odd = when(Time::new(60, 25 * 60));
        assert_eq!((odd.unix_timestamp(), odd.offset()), (60, UtcOffset::UTC));
        let fine = when(Time::new(60, -150));
        assert_eq!(fine.offset(), UtcOffset::from_hms(-2, -30, 0).unwrap());
    }

    #[tokio::test]
    async fn branches_put_the_default_first_then_newest_with_divergence() {
        let sandbox = Sandbox::new().await;
        let first = sandbox.commit("main", &[], &[Put("a", b"1")], 10, "m1");
        let second = sandbox.commit("main", &[first], &[Put("a", b"2")], 20, "m2");
        let wip = sandbox.commit("wip", &[second], &[Put("w", b"1")], 30, "w1");
        sandbox.commit("wip", &[wip], &[Put("w", b"2")], 40, "w2");
        sandbox
            .repo
            .reference("refs/heads/stale", first, false, "x")
            .unwrap();
        sandbox
            .repo
            .reference("refs/heads/alpha", first, false, "x")
            .unwrap();
        sandbox.commit("orphan", &[], &[Put("o", b"1")], 5, "o");

        let listing = sandbox.store.branches("alice", "kibotos", 1).await.unwrap();
        let rows: Vec<_> = listing
            .items
            .iter()
            .map(|branch| {
                (
                    branch.name.as_str(),
                    branch.default,
                    branch.divergence.map(|d| (d.ahead, d.behind)),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("main", true, None),
                ("wip", false, Some((2, 0))),
                ("alpha", false, Some((0, 1))),
                ("stale", false, Some((0, 1))),
                ("orphan", false, Some((1, 2))),
            ]
        );
        assert!(!listing.more);
        assert_eq!(listing.items[0].commit.sha, second.to_string());
        assert_eq!(listing.items[0].commit.subject, "m2");

        sandbox.repo.set_head("refs/heads/gone").unwrap();
        let listing = sandbox.store.branches("alice", "kibotos", 1).await.unwrap();
        assert!(
            listing
                .items
                .iter()
                .all(|branch| !branch.default && branch.divergence.is_none()),
            "{listing:?}"
        );
    }

    #[tokio::test]
    async fn branches_and_tags_page_fifty_at_a_time() {
        let sandbox = Sandbox::new().await;
        let id = sandbox.commit("main", &[], &[Put("a", b"1")], 10, "m1");
        for n in 0..54 {
            sandbox
                .repo
                .reference(&format!("refs/heads/b{n:02}"), id, false, "x")
                .unwrap();
            sandbox
                .repo
                .reference(&format!("refs/tags/t{n:02}"), id, false, "x")
                .unwrap();
        }
        let first = sandbox.store.branches("alice", "kibotos", 1).await.unwrap();
        assert_eq!((first.items.len(), first.more), (50, true));
        assert_eq!(first.items[1].name, "b00");
        let second = sandbox.store.branches("alice", "kibotos", 2).await.unwrap();
        assert_eq!((second.items.len(), second.more), (5, false));
        assert_eq!(second.items[4].name, "b53");
        let past = sandbox.store.branches("alice", "kibotos", 3).await.unwrap();
        assert_eq!((past.items.len(), past.more), (0, false));

        let tags = sandbox.store.tags("alice", "kibotos", 2).await.unwrap();
        assert_eq!((tags.items.len(), tags.more), (4, false));
        assert_eq!(tags.items[0].name, "t50");
    }

    #[tokio::test]
    async fn tags_list_newest_first_with_the_outermost_annotation() {
        let sandbox = Sandbox::new().await;
        let old = sandbox.commit("main", &[], &[Put("a", b"1")], 10, "one");
        let new = sandbox.commit("main", &[old], &[Put("a", b"2")], 20, "two");
        let repo = &sandbox.repo;
        let tagger =
            Signature::new("Tia", "tia@example.com", &Time::new(1_700_000_000, 60)).unwrap();
        let release = repo
            .tag(
                "v1.0",
                &repo.find_object(new, None).unwrap(),
                &tagger,
                "Release 1.0\n\n",
                false,
            )
            .unwrap();
        repo.tag(
            "nested",
            &repo.find_object(release, None).unwrap(),
            &tagger,
            "outer\n",
            false,
        )
        .unwrap();
        repo.reference("refs/tags/v1.0-rc", new, false, "x")
            .unwrap();
        repo.reference("refs/tags/v0.1", old, false, "x").unwrap();
        let tree = repo.find_commit(old).unwrap().tree_id();
        repo.reference("refs/tags/tree-tag", tree, false, "x")
            .unwrap();

        let listing = sandbox.store.tags("alice", "kibotos", 1).await.unwrap();
        let rows: Vec<_> = listing
            .items
            .iter()
            .map(|tag| {
                (
                    tag.name.as_str(),
                    tag.commit.subject.as_str(),
                    tag.annotation.as_ref().map(|a| a.message.as_str()),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("nested", "two", Some("outer")),
                ("v1.0", "two", Some("Release 1.0")),
                ("v1.0-rc", "two", None),
                ("v0.1", "one", None),
            ]
        );
        let tagged_by = listing.items[1]
            .annotation
            .as_ref()
            .unwrap()
            .tagger
            .as_ref()
            .unwrap();
        assert_eq!(
            (tagged_by.name.as_str(), tagged_by.time.unix_timestamp()),
            ("Tia", 1_700_000_000)
        );

        let stats = sandbox.store.stats("alice", "kibotos").await.unwrap();
        assert_eq!(
            stats,
            Stats {
                empty: false,
                branches: 1,
                tags: 4
            },
            "the tree tag is not counted"
        );
    }

    #[tokio::test]
    async fn stats_of_an_empty_repo() {
        let sandbox = Sandbox::new().await;
        assert_eq!(
            sandbox.store.stats("alice", "kibotos").await.unwrap(),
            Stats {
                empty: true,
                branches: 0,
                tags: 0
            }
        );
        let branches = sandbox.store.branches("alice", "kibotos", 1).await.unwrap();
        let tags = sandbox.store.tags("alice", "kibotos", 1).await.unwrap();
        assert_eq!((branches.items.len(), tags.items.len()), (0, 0));
    }

    #[tokio::test]
    async fn compare_counts_divergence_with_and_without_a_merge_base() {
        let sandbox = Sandbox::new().await;
        let first = sandbox.commit("main", &[], &[Put("a", b"1")], 10, "m1");
        let main = sandbox.commit("main", &[first], &[Put("a", b"2")], 20, "m2");
        let feature = sandbox.commit("feature", &[first], &[Put("f", b"1")], 30, "f1");
        let orphan = sandbox.commit("orphan", &[], &[Put("o", b"1")], 5, "o");

        let compared = sandbox
            .store
            .compare("alice", "kibotos", &rev("main"), &rev("feature"))
            .await
            .unwrap();
        assert_eq!(
            compared,
            Comparison {
                base: main.to_string(),
                head: feature.to_string(),
                merge_base: Some(first.to_string()),
                divergence: Divergence {
                    ahead: 1,
                    behind: 1
                },
            }
        );
        let unrelated = sandbox
            .store
            .compare("alice", "kibotos", &rev("main"), &rev("orphan"))
            .await
            .unwrap();
        assert_eq!(unrelated.merge_base, None);
        assert_eq!(unrelated.head, orphan.to_string());
        assert_eq!(
            unrelated.divergence,
            Divergence {
                ahead: 1,
                behind: 2
            }
        );

        let diff = sandbox
            .store
            .diff(
                "alice",
                "kibotos",
                Some(&rev(&first.to_string())),
                &rev("feature"),
            )
            .await
            .unwrap();
        assert_eq!(paths(&diff.files), [("f", Status::Added)]);
        let whole = sandbox
            .store
            .diff("alice", "kibotos", None, &rev("main"))
            .await
            .unwrap();
        assert_eq!(paths(&whole.files), [("a", Status::Added)]);
    }
}
