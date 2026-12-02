use git2::{Delta, DiffFile, DiffFindOptions, DiffOptions, FileMode, Repository, Tree};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{Error, lossy};

const MAX_FILES: usize = 300;
const MAX_SIDE: usize = 1024 * 1024;
const MAX_LINES: usize = 10_000;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const CONTEXT_LINES: u32 = 3;
const RENAME_THRESHOLD: u16 = 50;
const RENAME_LIMIT: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
    pub changed: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub status: Status,
    pub path: String,
    pub old_path: Option<String>,
    pub additions: usize,
    pub deletions: usize,
    pub patch: Patch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Patch {
    Text(Vec<Hunk>),
    Binary,
    Large,
    Omitted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

pub(crate) fn between(
    repo: &Repository,
    old: Option<&Tree<'_>>,
    new: &Tree<'_>,
) -> Result<Diff, Error> {
    let mut options = DiffOptions::new();
    options
        .context_lines(CONTEXT_LINES)
        .interhunk_lines(0)
        .include_typechange(true);
    let mut diff = repo.diff_tree_to_tree(old, Some(new), Some(&mut options))?;
    diff.find_similar(Some(
        DiffFindOptions::new()
            .renames(true)
            .copies(false)
            .rename_threshold(RENAME_THRESHOLD)
            .rename_limit(RENAME_LIMIT),
    ))?;
    let odb = repo.odb()?;
    let size = |file: DiffFile<'_>| -> Result<usize, git2::Error> {
        if file.id().is_zero() || file.mode() == FileMode::Commit {
            Ok(0)
        } else {
            Ok(odb.read_header(file.id())?.0)
        }
    };
    let changed = diff.deltas().len();
    let (mut budget, mut bytes) = (MAX_LINES, MAX_BYTES);
    let mut files = Vec::with_capacity(changed.min(MAX_FILES));
    for (index, delta) in diff.deltas().enumerate().take(MAX_FILES) {
        let status = match delta.status() {
            Delta::Added | Delta::Copied | Delta::Untracked => Status::Added,
            Delta::Deleted => Status::Deleted,
            Delta::Renamed => Status::Renamed,
            Delta::Modified
            | Delta::Typechange
            | Delta::Unmodified
            | Delta::Ignored
            | Delta::Unreadable
            | Delta::Conflicted => Status::Modified,
        };
        let shown = if status == Status::Deleted {
            delta.old_file()
        } else {
            delta.new_file()
        };
        let path = lossy(shown.path_bytes());
        let old_path = (status == Status::Renamed).then(|| lossy(delta.old_file().path_bytes()));
        let mut file = FileDiff {
            status,
            path,
            old_path,
            additions: 0,
            deletions: 0,
            patch: Patch::Large,
        };
        if size(delta.old_file())? > MAX_SIDE || size(delta.new_file())? > MAX_SIDE {
            files.push(file);
            continue;
        }
        let unified = match git2::Patch::from_diff(&diff, index)? {
            Some(unified) if !unified.delta().flags().is_binary() => unified,
            _ => {
                file.patch = Patch::Binary;
                files.push(file);
                continue;
            }
        };
        (_, file.additions, file.deletions) = unified.line_stats()?;
        let lines = (0..unified.num_hunks())
            .map(|hunk| unified.num_lines_in_hunk(hunk))
            .sum::<Result<usize, _>>()?;
        let length = unified.size(true, false, false);
        file.patch = if lines > budget || length > bytes {
            Patch::Omitted
        } else {
            budget -= lines;
            bytes -= length;
            Patch::Text(hunks(&unified)?)
        };
        files.push(file);
    }
    Ok(Diff {
        files,
        changed,
        truncated: changed > MAX_FILES,
    })
}

fn hunks(patch: &git2::Patch<'_>) -> Result<Vec<Hunk>, git2::Error> {
    let mut hunks = Vec::with_capacity(patch.num_hunks());
    for index in 0..patch.num_hunks() {
        let (hunk, count) = patch.hunk(index)?;
        let mut lines = Vec::with_capacity(count);
        for line in 0..count {
            let line = patch.line_in_hunk(index, line)?;
            let kind = match line.origin() {
                ' ' => LineKind::Context,
                '+' => LineKind::Added,
                '-' => LineKind::Removed,
                _ => continue,
            };
            let text = String::from_utf8_lossy(line.content());
            let text = text.strip_suffix('\n').unwrap_or(&text);
            lines.push(Line {
                kind,
                old: line.old_lineno(),
                new: line.new_lineno(),
                text: text.strip_suffix('\r').unwrap_or(text).to_owned(),
            });
        }
        hunks.push(Hunk {
            old_start: hunk.old_start(),
            old_lines: hunk.old_lines(),
            new_start: hunk.new_start(),
            new_lines: hunk.new_lines(),
            header: String::from_utf8_lossy(hunk.header()).trim_end().to_owned(),
            lines,
        });
    }
    Ok(hunks)
}

#[cfg(test)]
mod tests {
    use git2::Oid;

    use super::*;
    use crate::Sha;
    use crate::testing::Change::{Drop, Mode, Put};
    use crate::testing::Sandbox;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    async fn diff(sandbox: &Sandbox, id: Oid) -> Diff {
        let sha = Sha::parse(&id.to_string()).unwrap();
        sandbox
            .store
            .commit("alice", "kibotos", &sha)
            .await
            .unwrap()
            .diff
    }

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> Line {
        Line {
            kind,
            old,
            new,
            text: text.to_owned(),
        }
    }

    fn file<'d>(diff: &'d Diff, path: &str) -> &'d FileDiff {
        diff.files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("{path} not in {diff:?}"))
    }

    #[tokio::test]
    async fn modified_files_carry_numbered_hunks_without_eof_markers() {
        use LineKind::{Added, Context, Removed};

        let sandbox = Sandbox::new().await;
        let base = sandbox.commit(
            "main",
            &[],
            &[
                Put("notes.txt", b"one\ntwo\nthree\n"),
                Put("dos.txt", b"a\r\nb\r\n"),
            ],
            1,
            "base",
        );
        let id = sandbox.commit(
            "main",
            &[base],
            &[
                Put("notes.txt", b"one\n2\nthree\nfour"),
                Put("dos.txt", b"a\r\nc\r\n"),
            ],
            2,
            "edit",
        );
        let diff = diff(&sandbox, id).await;
        assert_eq!((diff.changed, diff.truncated), (2, false));
        let notes = file(&diff, "notes.txt");
        assert_eq!(
            (
                notes.status,
                notes.old_path.as_deref(),
                notes.additions,
                notes.deletions
            ),
            (Status::Modified, None, 2, 1)
        );
        assert_eq!(
            notes.patch,
            Patch::Text(vec![Hunk {
                old_start: 1,
                old_lines: 3,
                new_start: 1,
                new_lines: 4,
                header: "@@ -1,3 +1,4 @@".into(),
                lines: vec![
                    line(Context, Some(1), Some(1), "one"),
                    line(Removed, Some(2), None, "two"),
                    line(Added, None, Some(2), "2"),
                    line(Context, Some(3), Some(3), "three"),
                    line(Added, None, Some(4), "four"),
                ],
            }])
        );
        let Patch::Text(hunks) = &file(&diff, "dos.txt").patch else {
            panic!("{diff:?}");
        };
        let texts: Vec<_> = hunks[0]
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(texts, ["a", "b", "c"]);
    }

    #[tokio::test]
    async fn renames_deletions_and_additions() {
        let sandbox = Sandbox::new().await;
        let body = (1..=20)
            .map(|n| format!("line {n}\n"))
            .collect::<Vec<_>>()
            .concat();
        let base = sandbox.commit(
            "main",
            &[],
            &[
                Put("src/lib.rs", body.as_bytes()),
                Put("docs/old.md", b"a\nb\nc\n"),
            ],
            1,
            "base",
        );
        let moved = body.replace("line 7\n", "line seven\n");
        let id = sandbox.commit(
            "main",
            &[base],
            &[
                Drop("src/lib.rs"),
                Put("src/core.rs", moved.as_bytes()),
                Drop("docs/old.md"),
                Put("new.txt", b"hi\n"),
            ],
            2,
            "move",
        );
        let diff = diff(&sandbox, id).await;
        assert_eq!(diff.changed, 3, "a rename is one change");
        let renamed = file(&diff, "src/core.rs");
        assert_eq!(
            (
                renamed.status,
                renamed.old_path.as_deref(),
                renamed.additions,
                renamed.deletions
            ),
            (Status::Renamed, Some("src/lib.rs"), 1, 1)
        );
        let deleted = file(&diff, "docs/old.md");
        assert_eq!(
            (deleted.status, deleted.additions, deleted.deletions),
            (Status::Deleted, 0, 3)
        );
        let Patch::Text(hunks) = &deleted.patch else {
            panic!("{deleted:?}");
        };
        assert!(
            hunks[0]
                .lines
                .iter()
                .all(|line| line.kind == LineKind::Removed && line.new.is_none())
        );
        let added = file(&diff, "new.txt");
        assert_eq!(
            (added.status, added.additions, added.old_path.as_deref()),
            (Status::Added, 1, None)
        );
    }

    #[tokio::test]
    async fn binary_large_type_changes_and_submodules_skip_or_label_the_patch() {
        let sandbox = Sandbox::new().await;
        let big = vec![b'x'; MAX_SIDE + 1];
        let base = sandbox.commit(
            "main",
            &[],
            &[
                Put("logo.png", PNG),
                Put("big.txt", b"small\n"),
                Put("link", b"target\n"),
            ],
            1,
            "base",
        );
        let id = sandbox.commit(
            "main",
            &[base],
            &[
                Put("logo.png", &[PNG, b"\0more"].concat()),
                Put("big.txt", &big),
                Mode("link", b"target", FileMode::Link),
                Mode("vendor", b"not really a commit", FileMode::Commit),
            ],
            2,
            "change",
        );
        let diff = diff(&sandbox, id).await;
        let summary: Vec<_> = diff
            .files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.status,
                    file.additions,
                    file.deletions,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("big.txt", Status::Modified, 0, 0),
                ("link", Status::Modified, 0, 0),
                ("logo.png", Status::Modified, 0, 0),
                ("vendor", Status::Added, 1, 0),
            ]
        );
        assert_eq!(file(&diff, "big.txt").patch, Patch::Large);
        assert_eq!(file(&diff, "logo.png").patch, Patch::Binary);
        assert_eq!(
            file(&diff, "link").patch,
            Patch::Text(vec![]),
            "a type change has no lines"
        );
    }

    #[tokio::test]
    async fn only_three_hundred_files_are_listed() {
        let sandbox = Sandbox::new().await;
        let names: Vec<String> = (0..=MAX_FILES).map(|n| format!("f{n:03}")).collect();
        let changes: Vec<_> = names.iter().map(|name| Put(name, b"x\n")).collect();
        let id = sandbox.commit("main", &[], &changes, 1, "many");
        let diff = diff(&sandbox, id).await;
        assert_eq!(
            (diff.files.len(), diff.changed, diff.truncated),
            (MAX_FILES, MAX_FILES + 1, true)
        );
        assert_eq!(diff.files.last().unwrap().path, "f299");
    }

    #[tokio::test]
    async fn files_past_the_line_budget_keep_counts_but_omit_lines() {
        let sandbox = Sandbox::new().await;
        let long = "x\n".repeat(MAX_LINES + 1);
        let fits = "y\n".repeat(MAX_LINES - 1);
        let id = sandbox.commit(
            "main",
            &[],
            &[
                Put("a-long.txt", long.as_bytes()),
                Put("b-fits.txt", fits.as_bytes()),
                Put("c-one.txt", b"z\n"),
                Put("d-two.txt", b"z\nz\n"),
            ],
            1,
            "lines",
        );
        let diff = diff(&sandbox, id).await;
        let summary: Vec<_> = diff
            .files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.additions,
                    matches!(file.patch, Patch::Text(_)),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("a-long.txt", MAX_LINES + 1, false),
                ("b-fits.txt", MAX_LINES - 1, true),
                ("c-one.txt", 1, true),
                ("d-two.txt", 2, false),
            ]
        );
        assert_eq!(file(&diff, "d-two.txt").patch, Patch::Omitted);
    }

    #[tokio::test]
    async fn files_past_the_byte_budget_keep_counts_but_omit_lines() {
        let sandbox = Sandbox::new().await;
        let names = ["a.txt", "b.txt", "c.txt"];
        let (old, new) = ("a".repeat(1_000_000), "b".repeat(1_000_000));
        let base = sandbox.commit(
            "main",
            &[],
            &names.map(|name| Put(name, old.as_bytes())),
            1,
            "one long line each",
        );
        let id = sandbox.commit(
            "main",
            &[base],
            &names.map(|name| Put(name, new.as_bytes())),
            2,
            "rewrite them",
        );
        let diff = diff(&sandbox, id).await;
        let summary: Vec<_> = diff
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.additions, file.deletions))
            .collect();
        assert_eq!(summary, [("a.txt", 1, 1), ("b.txt", 1, 1), ("c.txt", 1, 1)]);
        assert!(matches!(file(&diff, "a.txt").patch, Patch::Text(_)));
        assert_eq!(file(&diff, "b.txt").patch, Patch::Omitted);
        assert_eq!(file(&diff, "c.txt").patch, Patch::Omitted);
        let bytes: usize = diff
            .files
            .iter()
            .filter_map(|file| match &file.patch {
                Patch::Text(hunks) => Some(hunks),
                _ => None,
            })
            .flatten()
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.text.len())
            .sum();
        assert!(bytes <= MAX_BYTES, "{bytes}");
    }
}
