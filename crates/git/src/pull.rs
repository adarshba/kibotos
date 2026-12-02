use git2::{DiffOptions, ErrorCode, Index, Oid, Repository, Signature, Sort};
use kibotos_core::{Mergeability, Strategy};
use tokio::task;

use crate::history::summarize;
use crate::{CommitSummary, Error, Listing, Sha, Store, lossy, open};

const MAX_CONFLICTS: usize = 50;
const EXCERPT: u32 = 3;
const REFLOG: &str = "kibotos: pull request";

fn find_exact<'repo>(
    repo: &'repo Repository,
    refname: &str,
) -> Result<Option<git2::Reference<'repo>>, git2::Error> {
    for reference in repo.references_glob(refname)? {
        let reference = reference?;
        if reference.name_bytes() == refname.as_bytes() {
            return Ok(Some(reference));
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tips {
    pub source: Option<Sha>,
    pub target: Option<Sha>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Push {
    pub added: u32,
    pub forced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub base: Sha,
    pub merge_base: Option<Sha>,
    pub ahead: usize,
    pub mergeability: Mergeability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    pub target: String,
    pub base: Sha,
    pub head: Sha,
    pub strategy: Strategy,
    pub message: String,
    pub author: Signer,
    pub committer: Signer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub line: Option<u32>,
    pub excerpt: Vec<String>,
}

impl Store {
    pub async fn tips(
        &self,
        owner: &str,
        name: &str,
        source: &str,
        target: &str,
    ) -> Result<Tips, Error> {
        let path = self.path(owner, name)?;
        let (source, target) = (source.to_owned(), target.to_owned());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            Ok(Tips {
                source: tip(&repo, &source)?,
                target: tip(&repo, &target)?,
            })
        })
        .await?
    }

    pub async fn track(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        old: Option<&Sha>,
        new: &Sha,
    ) -> Result<Push, Error> {
        let path = self.path(owner, name)?;
        let (old, new) = (old.cloned(), new.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let new = new.oid()?;
            let head = format!("refs/pull/{number}/head");
            let current = match repo.find_reference(&head) {
                Ok(reference) => reference.target(),
                Err(err) if err.code() == ErrorCode::NotFound => None,
                Err(err) => return Err(err.into()),
            };
            let written = match current {
                Some(current) if current == new => Ok(()),
                Some(current) => repo
                    .reference_matching(&head, new, true, current, REFLOG)
                    .map(drop),
                None => repo.reference(&head, new, false, REFLOG).map(drop),
            };
            written.map_err(moved)?;
            let Some(old) = old else {
                return Ok(Push {
                    added: 0,
                    forced: false,
                });
            };
            let old = old.oid()?;
            if old == new {
                return Ok(Push {
                    added: 0,
                    forced: false,
                });
            }
            if let Err(err) = repo.find_commit(old) {
                return if err.code() == ErrorCode::NotFound {
                    Ok(Push {
                        added: 0,
                        forced: true,
                    })
                } else {
                    Err(err.into())
                };
            }
            let (added, lost) = repo.graph_ahead_behind(new, old)?;
            Ok(Push {
                added: u32::try_from(added).unwrap_or(u32::MAX),
                forced: lost > 0,
            })
        })
        .await?
    }

    pub async fn snapshot(
        &self,
        owner: &str,
        name: &str,
        base: &Sha,
        head: &Sha,
    ) -> Result<Snapshot, Error> {
        let path = self.path(owner, name)?;
        let (base, head) = (base.clone(), head.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let (base, head) = (base.oid()?, head.oid()?);
            let merge_base = merge_base(&repo, base, head)?;
            let (ahead, _) = repo.graph_ahead_behind(head, base)?;
            let mergeability = match merge_base {
                None => Mergeability::Unrelated,
                Some(found) if found == base => Mergeability::Clean { fast_forward: true },
                Some(found) if found == head => Mergeability::Clean {
                    fast_forward: false,
                },
                Some(_) => {
                    let index = merged(&repo, base, head)?;
                    if index.has_conflicts() {
                        Mergeability::Conflicted {
                            paths: conflicts(&index)?,
                        }
                    } else {
                        Mergeability::Clean {
                            fast_forward: false,
                        }
                    }
                }
            };
            Ok(Snapshot {
                base: Sha::of(base),
                merge_base: merge_base.map(Sha::of),
                ahead,
                mergeability,
            })
        })
        .await?
    }

    pub async fn merge(
        &self,
        owner: &str,
        name: &str,
        request: MergeRequest,
    ) -> Result<Sha, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let (base, head) = (request.base.oid()?, request.head.oid()?);
            if base == head || repo.graph_descendant_of(base, head)? {
                return Ok(request.base);
            }
            let new = match request.strategy {
                Strategy::FastForward => {
                    if merge_base(&repo, base, head)? != Some(base) {
                        return Err(Error::NotFastForward);
                    }
                    head
                }
                Strategy::Merge | Strategy::Squash => {
                    let mut index = merged(&repo, base, head)?;
                    if index.has_conflicts() {
                        return Err(Error::Conflicted(conflicts(&index)?));
                    }
                    let tree = repo.find_tree(index.write_tree_to(&repo)?)?;
                    let parents = if request.strategy == Strategy::Merge {
                        vec![repo.find_commit(base)?, repo.find_commit(head)?]
                    } else {
                        vec![repo.find_commit(base)?]
                    };
                    repo.commit(
                        None,
                        &signature(&request.author)?,
                        &signature(&request.committer)?,
                        &message(&request.message),
                        &tree,
                        &parents.iter().collect::<Vec<_>>(),
                    )?
                }
            };
            repo.reference_matching(
                &format!("refs/heads/{}", request.target),
                new,
                true,
                base,
                REFLOG,
            )
            .map_err(moved)?;
            Ok(Sha::of(new))
        })
        .await?
    }

    pub async fn branch_tip(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<Option<Sha>, Error> {
        let path = self.path(owner, name)?;
        let branch = format!("refs/heads/{branch}");
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let reference = find_exact(&repo, &branch)?;
            Ok(reference.and_then(|reference| reference.target().map(Sha::of)))
        })
        .await?
    }

    pub async fn delete_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        expected: &Sha,
    ) -> Result<bool, Error> {
        let path = self.path(owner, name)?;
        let (branch, expected) = (format!("refs/heads/{branch}"), expected.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let Some(mut reference) = find_exact(&repo, &branch)? else {
                return Ok(false);
            };
            if reference.target() != Some(expected.oid()?) {
                return Ok(false);
            }
            match reference.delete().map_err(moved) {
                Ok(()) => Ok(true),
                Err(Error::RefMoved) => Ok(false),
                Err(err) => Err(err),
            }
        })
        .await?
    }

    pub async fn range(
        &self,
        owner: &str,
        name: &str,
        from: &Sha,
        to: &Sha,
        page: usize,
        size: usize,
    ) -> Result<Listing<CommitSummary>, Error> {
        let path = self.path(owner, name)?;
        let (from, to) = (from.clone(), to.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let mut walk = repo.revwalk()?;
            walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
            walk.push(to.oid()?)?;
            walk.hide(from.oid()?)?;
            let skip = page.saturating_sub(1).saturating_mul(size);
            let mut items = Vec::new();
            for oid in walk.skip(skip) {
                if items.len() == size {
                    return Ok(Listing { items, more: true });
                }
                items.push(summarize(&repo.find_commit(oid?)?));
            }
            Ok(Listing { items, more: false })
        })
        .await?
    }

    pub async fn place(
        &self,
        owner: &str,
        name: &str,
        path: &str,
        from: &Sha,
        to: &Sha,
        lines: &[u32],
    ) -> Result<Vec<Placed>, Error> {
        let git_dir = self.path(owner, name)?;
        let (path, from, to, lines) = (path.to_owned(), from.clone(), to.clone(), lines.to_vec());
        task::spawn_blocking(move || {
            let repo = open(&git_dir)?;
            let outdated = |excerpt| Placed {
                line: None,
                excerpt,
            };
            let Some(old) = blob(&repo, &from, &path)? else {
                return Ok(lines.iter().map(|_| outdated(Vec::new())).collect());
            };
            let old_text = text(&old);
            let Some(new) = blob(&repo, &to, &path)? else {
                return Ok(lines
                    .iter()
                    .map(|line| outdated(excerpt(&old_text, *line)))
                    .collect());
            };
            let new_text = text(&new);
            let hunks = if old.id() == new.id() {
                Vec::new()
            } else {
                hunks(&old, &new)?
            };
            Ok(lines
                .iter()
                .map(|line| match shift(&hunks, *line) {
                    Some(moved) if (1..=new_text.len()).contains(&(moved as usize)) => Placed {
                        line: Some(moved),
                        excerpt: excerpt(&new_text, moved),
                    },
                    _ => outdated(excerpt(&old_text, *line)),
                })
                .collect())
        })
        .await?
    }
}

fn tip(repo: &Repository, branch: &str) -> Result<Option<Sha>, Error> {
    match repo
        .find_reference(&format!("refs/heads/{branch}"))
        .and_then(|reference| reference.peel_to_commit())
    {
        Ok(commit) => Ok(Some(Sha::of(commit.id()))),
        Err(err) if matches!(err.code(), ErrorCode::NotFound | ErrorCode::InvalidSpec) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn merge_base(repo: &Repository, one: Oid, two: Oid) -> Result<Option<Oid>, Error> {
    match repo.merge_base(one, two) {
        Ok(oid) => Ok(Some(oid)),
        Err(err) if err.code() == ErrorCode::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn merged(repo: &Repository, base: Oid, head: Oid) -> Result<Index, Error> {
    Ok(repo.merge_commits(&repo.find_commit(base)?, &repo.find_commit(head)?, None)?)
}

fn conflicts(index: &Index) -> Result<Vec<String>, Error> {
    let mut paths = Vec::new();
    for conflict in index.conflicts()? {
        let conflict = conflict?;
        let entry = conflict
            .our
            .or(conflict.their)
            .or(conflict.ancestor)
            .map(|entry| lossy(Some(&entry.path)));
        paths.extend(entry);
    }
    paths.sort();
    paths.dedup();
    paths.truncate(MAX_CONFLICTS);
    Ok(paths)
}

fn moved(err: git2::Error) -> Error {
    match err.code() {
        ErrorCode::Modified | ErrorCode::Locked | ErrorCode::NotFound | ErrorCode::Exists => {
            Error::RefMoved
        }
        _ => err.into(),
    }
}

fn signature(signer: &Signer) -> Result<Signature<'static>, Error> {
    let clean = |text: &str| text.replace(['<', '>', '\n'], "");
    Ok(Signature::now(&clean(&signer.name), &clean(&signer.email))?)
}

fn message(text: &str) -> String {
    format!("{}\n", text.trim_end())
}

fn blob<'r>(repo: &'r Repository, sha: &Sha, path: &str) -> Result<Option<git2::Blob<'r>>, Error> {
    let commit = match repo.find_commit(sha.oid()?) {
        Ok(commit) => commit,
        Err(err) if err.code() == ErrorCode::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let entry = match commit.tree()?.get_path(std::path::Path::new(path)) {
        Ok(entry) => entry,
        Err(err) if err.code() == ErrorCode::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    Ok(entry.to_object(repo)?.into_blob().ok())
}

fn text(blob: &git2::Blob<'_>) -> Vec<String> {
    String::from_utf8_lossy(blob.content())
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .collect()
}

fn excerpt(lines: &[String], line: u32) -> Vec<String> {
    let end = (line as usize).min(lines.len());
    let start = (line.saturating_sub(EXCERPT) as usize).min(end);
    lines[start..end].to_vec()
}

#[derive(Debug, Clone, Copy)]
struct Span {
    old_start: u32,
    old_lines: u32,
    new_lines: u32,
}

fn hunks(old: &git2::Blob<'_>, new: &git2::Blob<'_>) -> Result<Vec<Span>, Error> {
    let mut options = DiffOptions::new();
    options.context_lines(0).interhunk_lines(0).force_text(true);
    let patch = git2::Patch::from_blobs(old, None, new, None, Some(&mut options))?;
    let mut spans = Vec::with_capacity(patch.num_hunks());
    for index in 0..patch.num_hunks() {
        let (hunk, _) = patch.hunk(index)?;
        spans.push(Span {
            old_start: hunk.old_start(),
            old_lines: hunk.old_lines(),
            new_lines: hunk.new_lines(),
        });
    }
    Ok(spans)
}

fn shift(hunks: &[Span], line: u32) -> Option<u32> {
    let mut moved = i64::from(line);
    for hunk in hunks {
        let delta = i64::from(hunk.new_lines) - i64::from(hunk.old_lines);
        if hunk.old_lines == 0 {
            if line > hunk.old_start {
                moved += delta;
            }
        } else if line >= hunk.old_start + hunk.old_lines {
            moved += delta;
        } else if line >= hunk.old_start {
            return None;
        }
    }
    u32::try_from(moved).ok()
}

#[cfg(test)]
mod tests {
    use git2::Oid;

    use super::*;
    use crate::testing::Change::{Drop, Put};
    use crate::testing::Sandbox;

    fn sha(oid: Oid) -> Sha {
        Sha::parse(&oid.to_string()).unwrap()
    }

    fn signer(name: &str) -> Signer {
        Signer {
            name: name.to_owned(),
            email: format!("{}@example.com", name.to_lowercase()),
        }
    }

    fn request(base: Oid, head: Oid, strategy: Strategy, message: &str) -> MergeRequest {
        MergeRequest {
            target: "main".into(),
            base: sha(base),
            head: sha(head),
            strategy,
            message: message.into(),
            author: signer("Bob"),
            committer: signer("Alice"),
        }
    }

    struct Fork {
        sandbox: Sandbox,
        base: Oid,
        main: Oid,
        head: Oid,
    }

    async fn fork() -> Fork {
        let sandbox = Sandbox::new().await;
        let base = sandbox.commit("main", &[], &[Put("a.txt", b"a\n")], 1, "base");
        let main = sandbox.commit("main", &[base], &[Put("m.txt", b"m\n")], 2, "on main");
        let head = sandbox.commit("feature", &[base], &[Put("f.txt", b"f\n")], 3, "on feature");
        Fork {
            sandbox,
            base,
            main,
            head,
        }
    }

    async fn merge(fork: &Fork, request: MergeRequest) -> Result<Sha, Error> {
        fork.sandbox.store.merge("alice", "kibotos", request).await
    }

    fn files(repo: &Repository, oid: Oid) -> Vec<String> {
        let tree = repo.find_commit(oid).unwrap().tree().unwrap();
        tree.iter()
            .map(|entry| entry.name().unwrap().to_owned())
            .collect()
    }

    fn main_tip(repo: &Repository) -> Oid {
        repo.find_reference("refs/heads/main")
            .unwrap()
            .target()
            .unwrap()
    }

    #[tokio::test]
    async fn tips_name_branch_heads_and_none_for_missing_ones() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        let tips = store
            .tips("alice", "kibotos", "feature", "main")
            .await
            .unwrap();
        assert_eq!(
            tips,
            Tips {
                source: Some(sha(fork.head)),
                target: Some(sha(fork.main))
            }
        );
        let gone = store
            .tips("alice", "kibotos", "nope", "a..b")
            .await
            .unwrap();
        assert_eq!((gone.source, gone.target), (None, None));
    }

    #[tokio::test]
    async fn merge_commit_has_two_parents_and_the_merger_as_author() {
        let fork = fork().await;
        let merged = merge(
            &fork,
            request(
                fork.main,
                fork.head,
                Strategy::Merge,
                "Merge pull request #2 from feature\n\nAdd f",
            ),
        )
        .await
        .unwrap();
        let repo = &fork.sandbox.repo;
        let commit = repo.find_commit(merged.oid().unwrap()).unwrap();
        assert_eq!(main_tip(repo), commit.id());
        assert_eq!(
            commit.parent_ids().collect::<Vec<_>>(),
            [fork.main, fork.head]
        );
        assert_eq!(commit.author().name().ok(), Some("Bob"));
        assert_eq!(commit.committer().name().ok(), Some("Alice"));
        assert_eq!(
            commit.message().ok(),
            Some("Merge pull request #2 from feature\n\nAdd f\n")
        );
        assert_eq!(files(repo, commit.id()), ["a.txt", "f.txt", "m.txt"]);
    }

    #[tokio::test]
    async fn squash_has_one_parent_and_the_merged_tree() {
        let fork = fork().await;
        let mut squash = request(fork.main, fork.head, Strategy::Squash, "Add f (#2)\n\n");
        squash.author = Signer {
            name: "Bo<b>".into(),
            email: "bob@example.com".into(),
        };
        let merged = merge(&fork, squash).await.unwrap();
        let repo = &fork.sandbox.repo;
        let commit = repo.find_commit(merged.oid().unwrap()).unwrap();
        assert_eq!(commit.parent_ids().collect::<Vec<_>>(), [fork.main]);
        assert_eq!(commit.author().name().ok(), Some("Bob"));
        assert_eq!(commit.author().email().ok(), Some("bob@example.com"));
        assert_eq!(commit.committer().email().ok(), Some("alice@example.com"));
        assert_eq!(commit.message().ok(), Some("Add f (#2)\n"));
        assert_eq!(files(repo, commit.id()), ["a.txt", "f.txt", "m.txt"]);
    }

    #[tokio::test]
    async fn fast_forward_moves_the_target_or_refuses_a_diverged_one() {
        let fork = fork().await;
        assert!(matches!(
            merge(
                &fork,
                request(fork.main, fork.head, Strategy::FastForward, "")
            )
            .await,
            Err(Error::NotFastForward)
        ));
        let repo = &fork.sandbox.repo;
        assert_eq!(main_tip(repo), fork.main);
        let ahead = fork
            .sandbox
            .commit("next", &[fork.main], &[Put("n.txt", b"n\n")], 4, "next");
        let merged = merge(&fork, request(fork.main, ahead, Strategy::FastForward, ""))
            .await
            .unwrap();
        assert_eq!(merged, sha(ahead));
        assert_eq!(main_tip(repo), ahead);
    }

    #[tokio::test]
    async fn a_moved_target_refuses_the_merge_and_keeps_the_ref() {
        let fork = fork().await;
        let pushed =
            fork.sandbox
                .commit("main", &[fork.main], &[Put("p.txt", b"p\n")], 4, "pushed");
        for strategy in [Strategy::Merge, Strategy::Squash] {
            assert!(matches!(
                merge(&fork, request(fork.main, fork.head, strategy, "m")).await,
                Err(Error::RefMoved)
            ));
        }
        assert_eq!(main_tip(&fork.sandbox.repo), pushed);
    }

    #[tokio::test]
    async fn a_head_already_in_the_target_merges_without_a_commit() {
        let fork = fork().await;
        let merged = merge(&fork, request(fork.main, fork.base, Strategy::Squash, "x"))
            .await
            .unwrap();
        assert_eq!(merged, sha(fork.main));
        assert_eq!(main_tip(&fork.sandbox.repo), fork.main);
    }

    #[tokio::test]
    async fn conflicts_list_their_paths_and_block_the_merge() {
        let sandbox = Sandbox::new().await;
        let base = sandbox.commit(
            "main",
            &[],
            &[Put("a.txt", b"one\n"), Put("b.txt", b"b\n")],
            1,
            "base",
        );
        let main = sandbox.commit(
            "main",
            &[base],
            &[Put("a.txt", b"main\n"), Drop("b.txt")],
            2,
            "main",
        );
        let head = sandbox.commit(
            "feature",
            &[base],
            &[Put("a.txt", b"feature\n"), Put("b.txt", b"changed\n")],
            3,
            "feature",
        );
        let snapshot = sandbox
            .store
            .snapshot("alice", "kibotos", &sha(main), &sha(head))
            .await
            .unwrap();
        assert_eq!(
            snapshot,
            Snapshot {
                base: sha(main),
                merge_base: Some(sha(base)),
                ahead: 1,
                mergeability: Mergeability::Conflicted {
                    paths: vec!["a.txt".into(), "b.txt".into()]
                },
            }
        );
        let err = sandbox
            .store
            .merge(
                "alice",
                "kibotos",
                request(main, head, Strategy::Merge, "m"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, Error::Conflicted(paths) if paths == &["a.txt", "b.txt"]),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn snapshots_tell_clean_fast_forward_and_unrelated_apart() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        let snap = |base, head| async move {
            store
                .snapshot("alice", "kibotos", &sha(base), &sha(head))
                .await
                .unwrap()
        };
        let diverged = snap(fork.main, fork.head).await;
        assert_eq!(
            (diverged.merge_base, diverged.ahead, diverged.mergeability),
            (
                Some(sha(fork.base)),
                1,
                Mergeability::Clean {
                    fast_forward: false
                }
            )
        );
        let ahead = snap(fork.base, fork.head).await;
        assert_eq!(
            ahead.mergeability,
            Mergeability::Clean { fast_forward: true }
        );
        let behind = snap(fork.main, fork.base).await;
        assert_eq!(
            (behind.ahead, behind.mergeability),
            (
                0,
                Mergeability::Clean {
                    fast_forward: false
                }
            )
        );
        let orphan = fork
            .sandbox
            .commit("orphan", &[], &[Put("o.txt", b"o\n")], 5, "orphan");
        let unrelated = snap(fork.main, orphan).await;
        assert_eq!(
            (
                unrelated.merge_base,
                unrelated.ahead,
                unrelated.mergeability
            ),
            (None, 1, Mergeability::Unrelated)
        );
        assert!(matches!(
            merge(&fork, request(fork.main, orphan, Strategy::FastForward, "")).await,
            Err(Error::NotFastForward)
        ));
    }

    #[tokio::test]
    async fn track_writes_the_head_ref_and_counts_the_push() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        let repo = &fork.sandbox.repo;
        let head_ref = || {
            repo.find_reference("refs/pull/2/head")
                .unwrap()
                .target()
                .unwrap()
        };

        let first = store
            .track("alice", "kibotos", 2, None, &sha(fork.head))
            .await
            .unwrap();
        assert_eq!(
            first,
            Push {
                added: 0,
                forced: false
            }
        );
        assert_eq!(head_ref(), fork.head);

        let one = fork
            .sandbox
            .commit("feature", &[fork.head], &[Put("g", b"g")], 4, "g");
        let two = fork
            .sandbox
            .commit("feature", &[one], &[Put("h", b"h")], 5, "h");
        let pushed = store
            .track("alice", "kibotos", 2, Some(&sha(fork.head)), &sha(two))
            .await
            .unwrap();
        assert_eq!(
            pushed,
            Push {
                added: 2,
                forced: false
            }
        );
        assert_eq!(head_ref(), two);

        let rewritten = fork
            .sandbox
            .commit("feature", &[fork.head], &[Put("g", b"G")], 6, "g2");
        let forced = store
            .track("alice", "kibotos", 2, Some(&sha(two)), &sha(rewritten))
            .await
            .unwrap();
        assert_eq!(
            forced,
            Push {
                added: 1,
                forced: true
            }
        );
        assert_eq!(head_ref(), rewritten);

        let again = store
            .track(
                "alice",
                "kibotos",
                2,
                Some(&sha(rewritten)),
                &sha(rewritten),
            )
            .await
            .unwrap();
        assert_eq!(
            again,
            Push {
                added: 0,
                forced: false
            }
        );
    }

    #[tokio::test]
    async fn branch_tips_are_the_unpeeled_target_or_none() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        let repo = &fork.sandbox.repo;
        let who = Signature::now("T", "t@example.com").unwrap();
        let tag = repo
            .tag_annotation_create(
                "v1",
                &repo.find_object(fork.head, None).unwrap(),
                &who,
                "v1",
            )
            .unwrap();
        repo.reference("refs/heads/tagged", tag, false, "test")
            .unwrap();
        let tip = |branch: &'static str| store.branch_tip("alice", "kibotos", branch);
        assert_eq!(tip("feature").await.unwrap(), Some(sha(fork.head)));
        assert_eq!(tip("tagged").await.unwrap(), Some(sha(tag)));
        for missing in ["gone", "a..b", "x.lock", ""] {
            assert_eq!(tip(missing).await.unwrap(), None, "{missing:?}");
        }
        assert!(
            store
                .delete_branch("alice", "kibotos", "tagged", &sha(tag))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn delete_branch_only_removes_the_expected_tip() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        assert!(
            !store
                .delete_branch("alice", "kibotos", "feature", &sha(fork.base))
                .await
                .unwrap()
        );
        assert!(
            fork.sandbox
                .repo
                .find_reference("refs/heads/feature")
                .is_ok()
        );
        assert!(
            store
                .delete_branch("alice", "kibotos", "feature", &sha(fork.head))
                .await
                .unwrap()
        );
        assert!(
            fork.sandbox
                .repo
                .find_reference("refs/heads/feature")
                .is_err()
        );
        assert!(
            !store
                .delete_branch("alice", "kibotos", "feature", &sha(fork.head))
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_branch_is_found_and_deleted_only_by_its_exact_name() {
        let fork = fork().await;
        let store = &fork.sandbox.store;
        let tip = sha(fork.head);
        assert_eq!(
            store
                .branch_tip("alice", "kibotos", "feature")
                .await
                .unwrap(),
            Some(tip.clone())
        );
        assert_eq!(
            store
                .branch_tip("alice", "kibotos", "FEATURE")
                .await
                .unwrap(),
            None
        );
        assert!(
            !store
                .delete_branch("alice", "kibotos", "FEATURE", &tip)
                .await
                .unwrap()
        );
        assert!(
            fork.sandbox
                .repo
                .find_reference("refs/heads/feature")
                .is_ok()
        );
    }

    #[tokio::test]
    async fn range_lists_commits_after_from_newest_first_by_page() {
        let sandbox = Sandbox::new().await;
        let base = sandbox.commit("main", &[], &[Put("a", b"a")], 1, "base");
        let mut tip = base;
        for n in 0..5 {
            tip = sandbox.commit(
                "feature",
                &[tip],
                &[Put("a", n.to_string().as_bytes())],
                2 + n,
                &format!("c{n}"),
            );
        }
        let page = |page| {
            let store = sandbox.store.clone();
            async move {
                store
                    .range("alice", "kibotos", &sha(base), &sha(tip), page, 2)
                    .await
                    .unwrap()
            }
        };
        let subjects = |listing: &Listing<CommitSummary>| -> Vec<String> {
            listing
                .items
                .iter()
                .map(|commit| commit.subject.clone())
                .collect()
        };
        let first = page(1).await;
        assert_eq!(
            (subjects(&first), first.more),
            (vec!["c4".into(), "c3".into()], true)
        );
        let last = page(3).await;
        assert_eq!((subjects(&last), last.more), (vec!["c0".into()], false));
    }

    #[tokio::test]
    async fn place_keeps_shifts_and_outdates_lines() {
        let sandbox = Sandbox::new().await;
        let old = sandbox.commit(
            "feature",
            &[],
            &[Put("f.txt", b"1\n2\n3\n4\n5\n6\n"), Put("gone.txt", b"x\n")],
            1,
            "old",
        );
        let new = sandbox.commit(
            "feature",
            &[old],
            &[Put("f.txt", b"0\n1\n2\nthree\n4\n5\n6\n"), Drop("gone.txt")],
            2,
            "new",
        );
        let place = |path: &'static str, from: Oid, lines: &'static [u32]| {
            let store = sandbox.store.clone();
            async move {
                store
                    .place("alice", "kibotos", path, &sha(from), &sha(new), lines)
                    .await
                    .unwrap()
            }
        };
        let placed = place("f.txt", old, &[1, 3, 5, 6, 9]).await;
        let lines: Vec<Option<u32>> = placed.iter().map(|placed| placed.line).collect();
        assert_eq!(lines, [Some(2), None, Some(6), Some(7), None]);
        assert_eq!(placed[2].excerpt, ["three", "4", "5"]);
        assert_eq!(
            placed[1].excerpt,
            ["1", "2", "3"],
            "outdated shows the original"
        );
        assert_eq!(placed[0].excerpt, ["0", "1"]);

        let same = place("f.txt", new, &[4]).await;
        assert_eq!(same[0].line, Some(4));
        let gone = place("gone.txt", old, &[1]).await;
        assert_eq!(
            gone,
            [Placed {
                line: None,
                excerpt: vec!["x".into()]
            }]
        );
        let never = place("never.txt", old, &[1]).await;
        assert_eq!(
            never,
            [Placed {
                line: None,
                excerpt: vec![]
            }]
        );
    }
}
