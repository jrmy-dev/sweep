use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use crate::candidate::{Action, Candidate, Kind, Text, Verdict};
use crate::sessions::Liveness;
use crate::rules::builds::artifact_names;
use crate::rules::git::{git, is_inside, liveness_key, normalize, repositories};
use crate::size::{dir_size, is_older, is_tree_older};
use crate::ScanConfig;

/// Ignored directories that a build or install recreates; losing them costs time, not work.
const REGENERABLE_DIRS: [&str; 13] = [
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".ruff_cache",
    ".mypy_cache",
    "coverage",
    ".gradle",
];

/// Presence of any of these in a worktree's git dir means an operation is half done.
const IN_PROGRESS_MARKERS: [&str; 6] =
    ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"];

/// `liveness` must have been captured before any rule started a git child process, which
/// would otherwise show up in it as a process working in the repository.
pub fn scan(config: &ScanConfig, liveness: &Liveness) -> Vec<Candidate> {
    repositories(config)
        .par_iter()
        .flat_map(|repo| linked_worktrees(repo).into_par_iter().map(move |wt| (repo, wt)))
        .map(|(repo, wt)| assess(repo, wt, liveness, config.worktree_min_age))
        .collect()
}

/// Re-runs every gate on one worktree, right before it is removed: sessions start and files
/// change between the scan and the action, so the scan's verdict cannot be trusted by then.
pub fn recheck(repo: &Path, worktree: &Path, config: &ScanConfig) -> (Verdict, String, Text) {
    let target = normalize(worktree);
    let Some(wt) = linked_worktrees(repo).into_iter().find(|wt| normalize(&wt.path) == target) else {
        return (Verdict::Keep, "No longer a linked worktree of this repository".into(), Text::new("reason.wt_not_linked"));
    };
    let Judgement { verdict, reason: (reason, text), by_hand } =
        judge(repo, &wt, &Liveness::capture(&config.home), config.worktree_min_age);
    // Reported as `keep` so that no approval given at scan time can cover it: a removal sweep must
    // never run itself, or a `review` that only means a gate could not run. An approval covers the
    // by-design reasons the user could see and accept, nothing else.
    if by_hand.is_some() || (verdict == Verdict::Review && !approvable(&text)) {
        return (Verdict::Keep, reason, text);
    }
    (verdict, reason, text)
}

/// The `review` reasons an approval covers: the by-design ones the user can see and accept.
/// Any other `review` means a gate could not run, which no approval covers.
fn approvable(reason: &Text) -> bool {
    matches!(reason.key.as_str(), "reason.wt_not_agent" | "reason.wt_recent")
}

/// The linked worktree holding `dir`, assessed as a scan would, when it belongs to a repository
/// under the configured roots. `None` for a main worktree or any folder outside a worktree.
pub fn containing(config: &ScanConfig, dir: &Path) -> Option<Candidate> {
    // Before any git child starts, which would otherwise count as a process working in the repository.
    let liveness = Liveness::capture(&config.home);
    let target = normalize(dir);
    repositories(config).into_iter().find_map(|repo| {
        let wt = linked_worktrees(&repo).into_iter().find(|wt| is_inside(&target, &normalize(&wt.path)))?;
        Some(assess(&repo, wt, &liveness, config.worktree_min_age))
    })
}

struct Worktree {
    path: PathBuf,
    locked: bool,
}

/// Branch and commit of a worktree, recorded before it is removed so it can be recreated.
pub fn describe_head(worktree: &Path) -> Option<String> {
    let sha = git(worktree, &["rev-parse", "HEAD"])?;
    Some(match git(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Some(branch) => format!("branch {} at {}", branch.trim(), sha.trim()),
        None => format!("detached HEAD at {}", sha.trim()),
    })
}

fn linked_worktrees(repo: &Path) -> Vec<Worktree> {
    let Some(out) = git(repo, &["worktree", "list", "--porcelain"]) else { return Vec::new() };
    parse_worktree_list(&out)
}

/// The first block of `git worktree list --porcelain` is the main worktree, which is never a candidate.
fn parse_worktree_list(porcelain: &str) -> Vec<Worktree> {
    porcelain
        .split("\n\n")
        .skip(1)
        .filter_map(|block| {
            let path = block.lines().find_map(|l| l.strip_prefix("worktree "))?;
            let locked = block.lines().any(|l| l == "locked" || l.starts_with("locked "));
            Some(Worktree { path: PathBuf::from(path.trim()), locked })
        })
        .collect()
}

fn assess(repo: &Path, wt: Worktree, liveness: &Liveness, min_age: Duration) -> Candidate {
    let Judgement { verdict, reason, by_hand } = judge(repo, &wt, liveness, min_age);
    let (action, hint_text) = match by_hand {
        // The recheck would refuse an approval anyway: offering one would only lead to a skip.
        None if verdict == Verdict::Review && !approvable(&reason.1) => {
            let path = wt.path.display();
            (
                Action::Manual {
                    hint: format!("Scan again once the check can run, or remove it by hand: `git worktree remove \"{path}\"`"),
                },
                Some(Text::new("hint.wt_retry").with("path", path)),
            )
        }
        None => (Action::GitWorktreeRemove { repo: repo.to_path_buf() }, None),
        Some((hint, text)) => (Action::Manual { hint }, Some(text)),
    };
    Candidate {
        kind: Kind::Worktree,
        label: format!(
            "Worktree {} ({})",
            wt.path.file_name().unwrap_or_default().to_string_lossy(),
            repo.file_name().unwrap_or_default().to_string_lossy()
        ),
        bytes: dir_size(&wt.path),
        exact: true,
        verdict,
        reason: reason.0,
        reason_text: Some(reason.1),
        hint_text,
        action,
        path: wt.path,
    }
}

/// `Safe` requires every gate to pass. A gate that cannot run yields `Review`.
/// The last element is set when sweep must never remove the worktree itself, approved or not:
/// `git worktree remove` deletes ignored files, and those have no other copy and no undo.
/// It says what the user has to look at before removing the worktree by hand.
#[cfg(test)]
fn verdict(repo: &Path, wt: &Worktree, liveness: &Liveness, min_age: Duration) -> (Verdict, String, Option<String>) {
    let Judgement { verdict, reason, by_hand } = judge(repo, wt, liveness, min_age);
    (verdict, reason.0, by_hand.map(|(hint, _)| hint))
}

/// A sentence in English next to its translatable form.
type Said = (String, Text);

struct Judgement {
    verdict: Verdict,
    reason: Said,
    by_hand: Option<Said>,
}

fn judge(repo: &Path, wt: &Worktree, liveness: &Liveness, min_age: Duration) -> Judgement {
    // `all` lists every untracked file instead of one line per directory; `matching` keeps an
    // ignored directory such as `node_modules/` as a single line despite that. Without
    // `quotePath=false`, a name like `données.db` comes back octal-escaped and matches no file.
    let status = git(
        &wt.path,
        &["-c", "core.quotePath=false", "status", "--porcelain", "--untracked-files=all", "--ignored=matching"],
    );
    let (ignored, dirty): (Vec<&str>, Vec<&str>) =
        status.iter().flat_map(|s| s.lines()).filter(|l| !l.is_empty()).partition(|l| l.starts_with("!! "));
    // Ignored files exist nowhere else: a `.env` or a local database is lost for good.
    let precious: Vec<&str> = ignored
        .iter()
        .map(|l| l[3..].trim_matches('"'))
        .filter(|p| !is_regenerable(&wt.path, p) && !has_identical_copy(&wt.path, repo, p))
        .collect();
    let (verdict, reason) = gates(repo, wt, liveness, min_age, status.is_some(), &dirty, &precious);
    let by_hand = if status.is_none() {
        Some((
            "Git status could not be read, so the ignored files a removal would delete are unknown".to_owned(),
            Text::new("hint.wt_no_status"),
        ))
    } else if precious.is_empty() {
        None
    } else {
        let (shown, more, text) = listed(&precious, 20, "hint.wt_precious");
        let path = wt.path.display();
        Some((
            format!(
                "Removing this worktree deletes ignored files that exist nowhere else: {shown}{more}. Save what you need, then run: `git worktree remove \"{path}\"`"
            ),
            text.with("path", path),
        ))
    };
    Judgement { verdict, reason, by_hand }
}

/// The first `limit` files joined for display, the English "and N more" tail, and the
/// translatable form: `key` alone, or `key_more` with the count of files left out.
fn listed(files: &[&str], limit: usize, key: &str) -> (String, String, Text) {
    let shown = files.iter().take(limit).copied().collect::<Vec<_>>().join(", ");
    if files.len() > limit {
        let left = files.len() - limit;
        let text = Text::new(&format!("{key}_more")).with("files", &shown).with("count", left);
        (shown, format!(" and {left} more"), text)
    } else {
        let text = Text::new(key).with("files", &shown);
        (shown, String::new(), text)
    }
}

fn gates(
    repo: &Path,
    wt: &Worktree,
    liveness: &Liveness,
    min_age: Duration,
    status_read: bool,
    dirty: &[&str],
    precious: &[&str],
) -> (Verdict, Said) {
    let said = |english: &str, key: &str| (english.to_owned(), Text::new(key));
    if wt.locked {
        return (Verdict::Keep, said("Locked by git, likely in use by a session", "reason.wt_locked"));
    }
    if let Some(reason) = liveness.user_within(&liveness_key(&wt.path), &liveness_key(repo)) {
        return (Verdict::Keep, reason);
    }

    // Any failure to read git state means we cannot prove the worktree is disposable.
    let Some(git_dir) = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).map(|s| PathBuf::from(s.trim())) else {
        return (Verdict::Review, said("Could not locate the worktree git directory", "reason.wt_no_git_dir"));
    };
    if let Some(marker) = IN_PROGRESS_MARKERS.iter().find(|m| git_dir.join(m).exists()) {
        return (
            Verdict::Keep,
            (format!("Git operation in progress ({marker})"), Text::new("reason.wt_in_progress").with("marker", marker)),
        );
    }
    if !status_read {
        return (Verdict::Review, said("Could not read git status", "reason.wt_no_status"));
    }
    if !dirty.is_empty() {
        return (
            Verdict::Keep,
            (
                format!("{} uncommitted or untracked file(s)", dirty.len()),
                Text::new("reason.wt_dirty").with("count", dirty.len()),
            ),
        );
    }
    let Some(unpushed) = unpushed_commits(&wt.path) else {
        return (Verdict::Review, said("Could not compare commits with other branches", "reason.wt_no_compare"));
    };
    let squashed_into = if unpushed > 0 {
        let Some(branch) = squash_merged_into(&wt.path) else {
            return (
                Verdict::Keep,
                (
                    format!("{unpushed} commit(s) not on any remote or other branch"),
                    Text::new("reason.wt_unpushed").with("count", unpushed),
                ),
            );
        };
        Some(branch)
    } else {
        None
    };

    if !precious.is_empty() {
        let (shown, more, text) = listed(precious, 3, "reason.wt_precious");
        return (Verdict::Review, (format!("Ignored files that cannot be regenerated: {shown}{more}"), text));
    }
    if let Some((reason, text)) = liveness.unreadable() {
        return (Verdict::Review, (reason.into(), text));
    }
    // A worktree outside an agent-managed directory was most likely created by the user on purpose.
    if !is_agent_managed(&wt.path, repo) {
        return (Verdict::Review, said("Clean and preserved, but not in an agent-managed folder", "reason.wt_not_agent"));
    }
    if !is_idle(&wt.path, &git_dir, min_age) {
        return (Verdict::Review, said("Clean and preserved, but recently active", "reason.wt_recent"));
    }
    let reason = match squashed_into {
        Some(branch) => (
            format!("Agent worktree: clean, squash-merged into {branch}, unused and idle past the minimum age"),
            Text::new("reason.wt_squashed").with("branch", branch),
        ),
        None => said(
            "Agent worktree: clean, commits preserved elsewhere, unused and idle past the minimum age",
            "reason.wt_safe",
        ),
    };
    (Verdict::Safe, reason)
}

/// Deeper in the tree, `data/build/` or `docs/dist/` are too often real content that merely
/// shares a build directory's name: there a directory only counts when the folder holding it
/// has the project file whose build or install recreates it, as in a monorepo package.
/// `__pycache__` is the exception: Python owns that name wherever it appears.
fn is_regenerable(worktree: &Path, ignored_path: &str) -> bool {
    let path = ignored_path.trim_end_matches('/');
    path.split('/').next().is_some_and(|first| REGENERABLE_DIRS.contains(&first))
        || path.split('/').any(|part| part == "__pycache__")
        || path.rsplit_once('/').is_some_and(|(project, name)| {
            REGENERABLE_DIRS.contains(&name) && artifact_names(&worktree.join(project)).contains(&name)
        })
}

/// Most bytes compared per ignored path: a larger copy is left to the user rather than read whole.
const COPY_COMPARE_LIMIT: u64 = 64 * 1024 * 1024;

/// An ignored file or folder whose every file the main worktree holds byte for byte, such as a
/// `CLAUDE.md` or an `.idea/` copied in when the worktree was made: removing this one loses
/// nothing. Anything missing, different, unreadable, a link, or too large to compare counts as
/// having no copy.
fn has_identical_copy(worktree: &Path, main: &Path, ignored_path: &str) -> bool {
    let relative = ignored_path.trim_end_matches('/');
    if relative.is_empty() || relative.split('/').any(|part| part == ".." || part == ".") {
        return false;
    }
    let mut budget = COPY_COMPARE_LIMIT;
    same_tree(&worktree.join(relative), &main.join(relative), &mut budget)
}

fn same_tree(ours: &Path, theirs: &Path, budget: &mut u64) -> bool {
    let (Ok(a), Ok(b)) = (fs::symlink_metadata(ours), fs::symlink_metadata(theirs)) else {
        return false;
    };
    if a.is_file() && b.is_file() {
        if a.len() != b.len() || a.len() > *budget {
            return false;
        }
        *budget -= a.len();
        return matches!((fs::read(ours), fs::read(theirs)), (Ok(x), Ok(y)) if x == y);
    }
    if !(a.is_dir() && b.is_dir()) {
        return false;
    }
    // Extra entries on the main side cost nothing, and there are always some when the worktree
    // itself sits in that folder, as in `.claude/worktrees/`.
    let Ok(entries) = fs::read_dir(ours) else { return false };
    entries.into_iter().all(|e| e.is_ok_and(|e| same_tree(&e.path(), &theirs.join(e.file_name()), budget)))
}

/// Checkouts, commits and staging touch the git dir without touching the worktree, so both are
/// checked. `index` and `logs/HEAD` may legitimately be absent; anything else unreadable counts
/// as active. The worktree is walked last and only until the first fresh entry: an edit deep in
/// the tree leaves every directory above it looking old.
fn is_idle(worktree: &Path, git_dir: &Path, min_age: Duration) -> bool {
    let now = SystemTime::now();
    let paths = [
        (git_dir.join("HEAD"), true),
        (git_dir.join("index"), false),
        (git_dir.join("logs/HEAD"), false),
    ];
    paths.iter().all(|(path, required)| match fs::metadata(path) {
        Ok(meta) => is_older(&meta, now, min_age),
        Err(e) => !required && e.kind() == std::io::ErrorKind::NotFound,
    }) && fs::metadata(worktree).is_ok_and(|meta| is_tree_older(worktree, &meta, now, min_age))
}

fn is_agent_managed(path: &Path, repo: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/").to_lowercase();
    ["/.claude/worktrees/", "/.claude-worktrees/", "/opencode/worktree/", "/.codex/worktrees/", "/.cursor/worktrees/"]
        .iter()
        .any(|marker| normalized.contains(marker))
        || is_sibling_worktrees_folder(path, repo)
}

/// `<repo>.worktrees/<name>` next to the repository, where agent sessions in VS Code put their
/// worktrees. Only that exact folder counts: a `.worktrees` anywhere else is someone's own layout.
fn is_sibling_worktrees_folder(path: &Path, repo: &Path) -> bool {
    let (Some(holder), Some(repo_parent), Some(repo_name)) = (path.parent(), repo.parent(), repo.file_name()) else {
        return false;
    };
    let mut expected = repo_name.to_os_string();
    expected.push(".worktrees");
    normalize(holder) == normalize(&repo_parent.join(expected))
}

/// Commits on HEAD that exist on no remote and on no local branch other than the current one.
fn unpushed_commits(worktree: &Path) -> Option<u64> {
    let current = git(worktree, &["symbolic-ref", "--quiet", "HEAD"]).map(|s| s.trim().to_owned());
    let refs = git(worktree, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"])?;
    let mut args: Vec<String> = vec!["rev-list".into(), "--count".into(), "HEAD".into(), "--not".into()];
    args.extend(refs.lines().filter(|r| Some(*r) != current.as_deref()).map(str::to_owned));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git(worktree, &args)?.trim().parse().ok()
}

/// Commits of the default branch since the merge base, among those touching the branch's files,
/// that are searched for the squash merge.
const SQUASH_SEARCH_DEPTH: &str = "--max-count=1000";

/// The default branch that already holds the branch's whole change, as after a squash-merge PR,
/// whose commits then sit on no other ref. Proven when one commit of that branch since the merge
/// base has every path the branch changed identical, content and mode, to HEAD: paths the branch
/// left alone are those of the merge base, so nothing of HEAD is lost. Only trees are compared,
/// so nothing is written and no merge driver the repository configures can run.
fn squash_merged_into(worktree: &Path) -> Option<String> {
    // A detached HEAD leaves no branch behind, so its commits would become unreachable.
    let current = git(worktree, &["symbolic-ref", "--quiet", "HEAD"])?.trim().to_owned();
    let origin = git(worktree, &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"]).map(|s| s.trim().to_owned());
    // Local `main` or `master` may lag behind the remote branch it tracks, which then holds the squash.
    let local = git(worktree, &["for-each-ref", "--format=%(refname)%0a%(upstream)", "refs/heads/main", "refs/heads/master"])
        .unwrap_or_default();
    origin
        .into_iter()
        .chain(local.lines().filter(|r| !r.is_empty()).map(str::to_owned))
        .filter(|r| *r != current)
        // `origin/HEAD` and the upstream of `main` are usually the same ref.
        .filter({
            let mut seen = HashSet::new();
            move |r| seen.insert(r.clone())
        })
        .find(|r| holds_change(worktree, r))
        .map(|r| r.strip_prefix("refs/heads/").or_else(|| r.strip_prefix("refs/remotes/")).unwrap_or(&r).to_owned())
}

fn holds_change(worktree: &Path, default: &str) -> bool {
    let Some(bases) = git(worktree, &["merge-base", "--all", default, "HEAD"]) else {
        return false;
    };
    // Several merge bases leave no single change to look for.
    let [base] = bases.lines().collect::<Vec<_>>()[..] else {
        return false;
    };
    // `.gitmodules` may tell diffs to hide a submodule bump, which must count as a change here.
    let Some(diff) = git(worktree, &["diff-tree", "-r", "--no-renames", "--ignore-submodules=none", "--raw", "--no-abbrev", "-z", base, "HEAD"]) else {
        return false;
    };
    let Some(wanted) = raw_entries(&diff).map(|e| e.into_iter().map(|(_, path, side)| (path, side)).collect::<HashMap<_, _>>()) else {
        return false;
    };
    // A branch whose commits cancel out was never merged, whatever its net change.
    if wanted.is_empty() {
        return false;
    }
    // One pass over the default branch keeps the commits that set one of those paths exactly as
    // HEAD has it: the squash is among them, so only they get the full comparison.
    let range = format!("{base}..{default}");
    // `log.follow` would turn a single-path log into rename tracking.
    let mut args = vec![
        "-c",
        "log.follow=false",
        "--literal-pathspecs",
        "log",
        "--no-show-signature",
        "--no-renames",
        "--ignore-submodules=none",
        "--raw",
        "--no-abbrev",
        "-z",
        "--format=%H",
        SQUASH_SEARCH_DEPTH,
        &range,
        "--",
    ];
    args.extend(wanted.keys().copied());
    let Some(log) = git(worktree, &args) else {
        return false;
    };
    let Some(entries) = raw_entries(&log) else {
        return false;
    };
    let candidates: HashSet<&str> =
        entries.into_iter().filter(|(_, path, side)| wanted.get(path) == Some(side)).filter_map(|(commit, _, _)| commit).collect();
    candidates.iter().any(|commit| changed_paths(worktree, commit).is_some_and(|differ| differ.iter().all(|p| !wanted.contains_key(p.as_str()))))
}

/// Latest commit header, path, and (mode, blob) on the new side.
type RawEntry<'a> = (Option<&'a str>, &'a str, (&'a str, &'a str));

/// Entries of `--raw -z` output; `None` when the output does not have that shape.
fn raw_entries(out: &str) -> Option<Vec<RawEntry<'_>>> {
    let mut entries = Vec::new();
    let mut commit = None;
    let mut tokens = out.split('\0');
    while let Some(token) = tokens.next() {
        // `log` puts the newlines around a commit header in the same token as the header.
        for piece in token.split('\n').filter(|p| !p.is_empty()) {
            let Some(meta) = piece.strip_prefix(':') else {
                commit = Some(piece);
                continue;
            };
            let [_, mode, _, blob, _] = meta.split(' ').collect::<Vec<_>>()[..] else {
                return None;
            };
            entries.push((commit, tokens.next()?, (mode, blob)));
        }
    }
    Some(entries)
}

fn changed_paths(worktree: &Path, commit: &str) -> Option<HashSet<String>> {
    let out = git(worktree, &["diff-tree", "-r", "--no-renames", "--ignore-submodules=none", "--name-only", "-z", commit, "HEAD"])?;
    Some(out.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const OLD: Duration = Duration::ZERO;
    const RECENT: Duration = Duration::from_secs(86_400);

    /// A throwaway repository under the system temp dir, removed on drop.
    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("sweep-worktrees-{}-{name}", std::process::id()));
            // `create_dir` fails on an existing directory, so cleanup can never hit foreign data.
            fs::create_dir(&root).unwrap();
            let fixture = Self { root };
            let repo = fixture.repo();
            fs::create_dir(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main"]);
            fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n.claude/\n").unwrap();
            fixture.commit(&repo, "init");
            fixture
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn commit(&self, dir: &Path, message: &str) {
            run(dir, &["add", "-A"]);
            run(dir, &["commit", "-q", "-m", message]);
        }

        fn worktree(&self, relative: &str) -> Worktree {
            let path = self.repo().join(relative);
            let branch = path.file_name().unwrap().to_string_lossy().into_owned();
            run(&self.repo(), &["worktree", "add", "-q", "-b", &branch, &path.to_string_lossy()]);
            Worktree { path, locked: false }
        }

        fn agent_worktree(&self) -> Worktree {
            self.worktree(".claude/worktrees/agent")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=sweep", "-c", "user.email=sweep@example.invalid", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    /// Tests never read the real registry or process table: a session of the
    /// developer running them must not change the outcome.
    fn nobody() -> Liveness {
        Liveness { session_cwds: Some(Vec::new()), process_cwds: Some(Vec::new()) }
    }

    #[test]
    fn parses_porcelain_and_skips_main_worktree() {
        let out = "worktree C:/r\nHEAD abc\nbranch refs/heads/main\n\nworktree C:/r/.claude/worktrees/a\nHEAD def\nbranch refs/heads/a\n\nworktree C:/r/.claude/worktrees/b\nHEAD 123\ndetached\nlocked claude session\n";
        let wts = parse_worktree_list(out);
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[0].path, PathBuf::from("C:/r/.claude/worktrees/a"));
        assert!(!wts[0].locked);
        assert!(wts[1].locked);
    }

    #[test]
    fn regenerable_dirs_need_a_project_file_below_the_top_level() {
        let fx = Fixture::new("regenerable");
        let wt = fx.repo();
        fs::create_dir_all(wt.join("packages/app")).unwrap();
        fs::write(wt.join("packages/app/package.json"), "{}").unwrap();
        fs::create_dir_all(wt.join("crates/core")).unwrap();
        fs::write(wt.join("crates/core/Cargo.toml"), "").unwrap();

        assert!(is_regenerable(&wt, "node_modules/"));
        assert!(is_regenerable(&wt, "target/debug/app.exe"));
        assert!(is_regenerable(&wt, "packages/app/node_modules/"));
        assert!(is_regenerable(&wt, "crates/core/target/"));
        // No Cargo.toml next to it, and `dist` is never assumed to be build output that deep.
        assert!(!is_regenerable(&wt, "packages/app/target/"));
        assert!(!is_regenerable(&wt, "docs/dist/"));
        assert!(!is_regenerable(&wt, "data/node_modules/"));
        assert!(!is_regenerable(&wt, ".env"));
        assert!(!is_regenerable(&wt, "packages/app/.env"));
        assert!(!is_regenerable(&wt, "targets/data.db"));
        assert!(is_regenerable(&wt, "src/pkg/__pycache__/"));
        assert!(is_regenerable(&wt, "src/pkg/__pycache__/mod.cpython-312.pyc"));
        assert!(!is_regenerable(&wt, "src/pkg/__pycache__data/x"));
    }

    #[test]
    fn ignored_files_identical_to_the_main_worktree_are_not_precious() {
        let fx = Fixture::new("copies");
        let wt = fx.agent_worktree();
        for dir in [fx.repo(), wt.path.clone()] {
            fs::write(dir.join(".env"), "SECRET=1").unwrap();
            fs::create_dir_all(dir.join(".claude/rules")).unwrap();
            fs::write(dir.join(".claude/rules/a.md"), "rule").unwrap();
        }
        let (verdict, reason, by_hand) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!((verdict, by_hand), (Verdict::Safe, None), "{reason}");

        // A folder with one more file in the worktree has something the main one lacks.
        fs::write(wt.path.join(".claude/rules/b.md"), "new").unwrap();
        let (verdict, reason, _) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains(".claude/"), "{reason}");
        fs::remove_file(wt.path.join(".claude/rules/b.md")).unwrap();

        // Same size, other bytes.
        fs::write(wt.path.join(".env"), "SECRET=2").unwrap();
        let (verdict, reason, _) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains(".env"), "{reason}");

        // No copy to compare against.
        fs::write(wt.path.join(".env"), "SECRET=1").unwrap();
        fs::remove_file(fx.repo().join(".env")).unwrap();
        assert_eq!(super::verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Review);
    }

    #[test]
    fn identical_copy_refuses_paths_leaving_the_worktree() {
        let fx = Fixture::new("escape");
        assert!(!has_identical_copy(&fx.repo(), &fx.repo(), "../repo/.gitignore"));
        assert!(!has_identical_copy(&fx.repo(), &fx.repo(), ""));
        assert!(has_identical_copy(&fx.repo(), &fx.repo(), ".gitignore"));
    }

    #[test]
    fn worktrees_folder_next_to_the_repository_is_agent_managed() {
        let fx = Fixture::new("siblings");
        let wt = fx.worktree("../repo.worktrees/feature");
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Safe, "{reason}");
        // Same folder name, but next to another repository or inside this one.
        for elsewhere in ["../other.worktrees/feature-2", ".worktrees/feature-3", "../repo.worktrees/deeper/feature-4"] {
            let wt = fx.worktree(elsewhere);
            assert_eq!(super::verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Review, "{elsewhere}");
        }
    }

    #[test]
    fn nested_untracked_and_nested_ignored_files_are_seen() {
        let fx = Fixture::new("nested");
        let wt = fx.agent_worktree();
        fs::create_dir_all(wt.path.join("packages/app/node_modules")).unwrap();
        fs::write(wt.path.join("packages/app/node_modules/dep.js"), "x").unwrap();
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains("packages/app/node_modules"), "{reason}");

        // Once the package that installs it is committed, the folder is only a reinstall away.
        fs::write(wt.path.join("packages/app/package.json"), "{}").unwrap();
        fx.commit(&wt.path, "package");
        run(&wt.path, &["branch", "kept"]);
        let (verdict, reason, by_hand) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!((verdict, by_hand), (Verdict::Safe, None), "{reason}");

        fs::create_dir_all(wt.path.join("notes/deep")).unwrap();
        fs::write(wt.path.join("notes/deep/a.txt"), "wip").unwrap();
        fs::write(wt.path.join("notes/deep/b.txt"), "wip").unwrap();
        let (verdict, reason, _) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reason.starts_with("2 "), "{reason}");
    }

    #[test]
    fn repository_configured_programs_are_not_run() {
        let fx = Fixture::new("fsmonitor");
        let wt = fx.agent_worktree();
        let marker = fx.root.join("ran.txt");
        let script = fx.root.join("monitor.sh");
        fs::write(&script, format!("#!/bin/sh\necho ran > '{}'\n", marker.to_string_lossy().replace('\\', "/"))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        run(&fx.repo(), &["config", "core.fsmonitor", &script.to_string_lossy().replace('\\', "/")]);

        // Proves the fixture is live: plain git does run the configured program.
        let plain = Command::new("git").arg("-C").arg(&wt.path).args(["status", "--porcelain"]).output().unwrap();
        assert!(plain.status.success());
        assert!(marker.exists(), "fixture fsmonitor program did not run");
        fs::remove_file(&marker).unwrap();

        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        assert!(describe_head(&wt.path).unwrap().starts_with("branch agent at "));
        assert!(!marker.exists());
    }

    #[test]
    fn clean_old_agent_worktree_is_safe() {
        let fx = Fixture::new("safe");
        let wt = fx.agent_worktree();
        fs::create_dir(wt.path.join("node_modules")).unwrap();
        fs::write(wt.path.join("node_modules/dep.js"), "x").unwrap();
        let git_dir = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).unwrap();
        let index = Path::new(git_dir.trim()).join("index");
        // Make the cached stat data stale so that a plain `git status` would rewrite the index.
        fs::write(wt.path.join(".gitignore"), fs::read(wt.path.join(".gitignore")).unwrap()).unwrap();
        let before = fs::metadata(&index).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn clean_recent_agent_worktree_is_review() {
        let fx = Fixture::new("recent");
        let wt = fx.agent_worktree();
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), RECENT).0, Verdict::Review);
    }

    #[test]
    fn clean_old_user_worktree_is_review() {
        let fx = Fixture::new("user");
        let wt = fx.worktree("../feature");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Review);
    }

    #[test]
    fn dirty_worktree_is_keep() {
        let fx = Fixture::new("dirty");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join("notes.txt"), "wip").unwrap();
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn ignored_env_file_is_review_and_named() {
        let fx = Fixture::new("ignored");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join(".env"), "SECRET=1").unwrap();
        let (verdict, reason, by_hand) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains(".env"), "{reason}");
        assert!(by_hand.is_some());
        // Nothing sweep can execute, so no approval can delete the file. The hint is about the
        // ignored file even when the verdict is decided by something else.
        fs::write(wt.path.join("notes.txt"), "wip").unwrap();
        let candidate = assess(&fx.repo(), wt, &nobody(), OLD);
        assert_eq!(candidate.verdict, Verdict::Keep);
        assert!(candidate.reason.contains("uncommitted"), "{}", candidate.reason);
        assert!(matches!(&candidate.action, Action::Manual { hint } if hint.contains(".env")), "{:?}", candidate.action);
    }

    #[test]
    fn ignored_file_with_a_non_ascii_name_is_compared_and_named_as_is() {
        let fx = Fixture::new("accents");
        fs::write(fx.repo().join(".gitignore"), ".env\nnode_modules/\n.claude/\ndonnées.db\n").unwrap();
        fx.commit(&fx.repo(), "ignore data");
        let wt = fx.agent_worktree();
        for dir in [fx.repo(), wt.path.clone()] {
            fs::write(dir.join("données.db"), "rows").unwrap();
        }
        let (verdict, reason, by_hand) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!((verdict, by_hand), (Verdict::Safe, None), "{reason}");

        fs::remove_file(fx.repo().join("données.db")).unwrap();
        let (verdict, reason, by_hand) = super::verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Review);
        assert!(reason.contains("données.db"), "{reason}");
        assert!(by_hand.is_some_and(|hint| hint.contains("données.db")));
    }

    #[test]
    fn locked_worktree_is_keep() {
        let fx = Fixture::new("locked");
        fx.agent_worktree();
        run(&fx.repo(), &["worktree", "lock", ".claude/worktrees/agent"]);
        let wt = linked_worktrees(&fx.repo()).pop().unwrap();
        assert!(wt.locked);
        let judged = judge(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(judged.verdict, Verdict::Keep);
        assert_eq!(judged.reason.1.key, "reason.wt_locked");
    }

    #[test]
    fn unreadable_status_is_review_and_left_to_the_user() {
        let fx = Fixture::new("nostatus");
        let wt = fx.agent_worktree();
        // The git dir is still found; only the index that `git status` reads is broken.
        let git_dir = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).unwrap();
        fs::write(Path::new(git_dir.trim()).join("index"), "not an index").unwrap();
        let judged = judge(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(judged.verdict, Verdict::Review);
        assert_eq!(judged.reason.1.key, "reason.wt_no_status");
        assert_eq!(judged.by_hand.map(|(_, text)| text.key).as_deref(), Some("hint.wt_no_status"));
        let candidate = assess(&fx.repo(), wt, &nobody(), OLD);
        assert!(matches!(candidate.action, Action::Manual { .. }), "{:?}", candidate.action);
        assert_eq!(candidate.hint_text.map(|text| text.key).as_deref(), Some("hint.wt_no_status"));
    }

    #[test]
    fn only_a_review_an_approval_covers_is_offered_for_approval() {
        let fx = Fixture::new("approvable");
        let blind = Liveness { session_cwds: None, process_cwds: Some(Vec::new()) };
        let candidate = assess(&fx.repo(), fx.agent_worktree(), &blind, OLD);
        assert_eq!(candidate.reason_text.map(|text| text.key).as_deref(), Some("reason.no_sessions"));
        assert!(matches!(candidate.action, Action::Manual { .. }), "{:?}", candidate.action);
        assert_eq!(candidate.hint_text.map(|text| text.key).as_deref(), Some("hint.wt_retry"));
        let candidate = assess(&fx.repo(), fx.worktree("../feature"), &nobody(), OLD);
        assert_eq!(candidate.reason_text.map(|text| text.key).as_deref(), Some("reason.wt_not_agent"));
        assert!(matches!(candidate.action, Action::GitWorktreeRemove { .. }), "{:?}", candidate.action);
    }

    #[test]
    fn worktree_whose_git_dir_is_missing_is_never_safe() {
        let fx = Fixture::new("nogitdir");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join(".git"), format!("gitdir: {}", fx.root.join("missing").display())).unwrap();
        let judged = judge(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(judged.verdict, Verdict::Review);
        assert_eq!(judged.reason.1.key, "reason.wt_no_git_dir");
        assert_eq!(judged.by_hand.map(|(_, text)| text.key).as_deref(), Some("hint.wt_no_status"));
    }

    #[test]
    fn unpushed_commit_is_keep() {
        let fx = Fixture::new("unpushed");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join("feature.txt"), "work").unwrap();
        fx.commit(&wt.path, "feature");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn detached_head_with_commits_on_no_ref_is_keep() {
        let fx = Fixture::new("detached");
        let wt = fx.agent_worktree();
        run(&wt.path, &["switch", "-q", "--detach"]);
        // Detached at a commit every branch holds: nothing would be lost.
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        fs::write(wt.path.join("feature.txt"), "work").unwrap();
        fx.commit(&wt.path, "feature");
        // A clean status must not hide a commit that only HEAD reaches.
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep, "{reason}");
        assert!(reason.contains("1 commit(s) not on any remote or other branch"), "{reason}");

        // Squashed into main, the commit still sits on no ref, and removal would orphan it.
        let head = git(&wt.path, &["rev-parse", "HEAD"]).unwrap();
        run(&fx.repo(), &["checkout", "-q", head.trim(), "--", "feature.txt"]);
        fx.commit(&fx.repo(), "squash detached work");
        assert_eq!(super::verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    fn commit_files(fx: &Fixture, wt: &Worktree, files: &[(&str, &str)]) {
        for (name, content) in files {
            fs::write(wt.path.join(name), content).unwrap();
            fx.commit(&wt.path, name);
        }
    }

    fn squash_into_main(fx: &Fixture) {
        run(&fx.repo(), &["merge", "-q", "--squash", "agent"]);
        fx.commit(&fx.repo(), "squash agent");
    }

    #[test]
    fn squash_merged_branch_passes() {
        let fx = Fixture::new("squashed");
        let wt = fx.agent_worktree();
        commit_files(&fx, &wt, &[("a.txt", "one"), ("b.txt", "two")]);
        squash_into_main(&fx);
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Safe, "{reason}");
        assert!(reason.contains("squash-merged into main"), "{reason}");

        // Later work on main touching the same file does not hide the squash commit.
        fs::write(fx.repo().join("a.txt"), "one, revised").unwrap();
        fx.commit(&fx.repo(), "revise");
        assert_eq!(super::verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);

        // Work added on the branch after the squash is in no other ref.
        commit_files(&fx, &wt, &[("c.txt", "three")]);
        assert_eq!(super::verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn squash_of_modified_and_deleted_files_passes() {
        let fx = Fixture::new("squashedits");
        fs::write(fx.repo().join("kept.txt"), "old").unwrap();
        fs::write(fx.repo().join("gone.txt"), "old").unwrap();
        fx.commit(&fx.repo(), "files");
        let wt = fx.agent_worktree();
        fs::write(wt.path.join("kept.txt"), "new").unwrap();
        fs::remove_file(wt.path.join("gone.txt")).unwrap();
        fx.commit(&wt.path, "edit");
        squash_into_main(&fx);
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Safe, "{reason}");
    }

    #[test]
    fn raw_entries_follow_commit_headers_and_reject_other_shapes() {
        let (a, b) = ("1".repeat(40), "2".repeat(40));
        let zero = "0".repeat(40);
        let log = format!(
            "{a}\0\n:100644 100644 {b} {a} M\0x.txt\0:100644 000000 {b} {zero} D\0y z.txt\0{b}\0\n:000000 100755 {zero} {b} A\0x.txt\0"
        );
        let entries = raw_entries(&log).unwrap();
        assert_eq!(
            entries,
            [
                (Some(a.as_str()), "x.txt", ("100644", a.as_str())),
                (Some(a.as_str()), "y z.txt", ("000000", zero.as_str())),
                (Some(b.as_str()), "x.txt", ("100755", b.as_str())),
            ]
        );
        assert_eq!(raw_entries(":100644 100644 M\0x.txt\0"), None);
        assert_eq!(raw_entries(&format!(":100644 100644 {a} {b} M")), None);
    }

    #[test]
    fn partially_merged_or_diverged_branch_is_keep() {
        let fx = Fixture::new("partial");
        let wt = fx.agent_worktree();
        commit_files(&fx, &wt, &[("a.txt", "one"), ("b.txt", "two")]);
        // Main holds only one of the two files.
        fs::write(fx.repo().join("a.txt"), "one").unwrap();
        fx.commit(&fx.repo(), "half");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
        // Main holds both paths, but not the branch's content.
        fs::write(fx.repo().join("b.txt"), "other").unwrap();
        fx.commit(&fx.repo(), "diverged");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn branch_whose_commits_cancel_out_is_keep() {
        let fx = Fixture::new("cancelled");
        let wt = fx.agent_worktree();
        commit_files(&fx, &wt, &[("a.txt", "one")]);
        run(&wt.path, &["revert", "--no-edit", "HEAD"]);
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Keep);
    }

    #[test]
    fn squash_without_a_default_branch_is_keep() {
        let fx = Fixture::new("nodefault");
        let wt = fx.agent_worktree();
        commit_files(&fx, &wt, &[("a.txt", "one")]);
        squash_into_main(&fx);
        run(&fx.repo(), &["branch", "-m", "main", "trunk"]);
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reason.contains("not on any remote or other branch"), "{reason}");
    }

    #[test]
    fn squash_merged_into_the_remote_default_branch_passes() {
        let fx = Fixture::new("origin");
        let wt = fx.agent_worktree();
        commit_files(&fx, &wt, &[("a.txt", "one")]);
        squash_into_main(&fx);
        // Only the remote-tracking ref holds the squash: the local branch is renamed and rewound.
        let main = git(&fx.repo(), &["rev-parse", "main"]).unwrap();
        run(&fx.repo(), &["update-ref", "refs/remotes/origin/trunk", main.trim()]);
        run(&fx.repo(), &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/trunk"]);
        run(&fx.repo(), &["branch", "-m", "main", "trunk"]);
        run(&fx.repo(), &["reset", "-q", "--hard", "HEAD~1"]);
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Safe, "{reason}");
        assert!(reason.contains("squash-merged into origin/trunk"), "{reason}");
    }

    #[test]
    fn merge_in_progress_is_keep() {
        let fx = Fixture::new("merging");
        let wt = fx.agent_worktree();
        let git_dir = git(&wt.path, &["rev-parse", "--absolute-git-dir"]).unwrap();
        fs::write(Path::new(git_dir.trim()).join("MERGE_HEAD"), "").unwrap();
        let (verdict, reason, _) = verdict(&fx.repo(), &wt, &nobody(), OLD);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reason.contains("MERGE_HEAD"), "{reason}");
    }

    #[test]
    fn live_session_or_process_is_keep() {
        let fx = Fixture::new("claimed");
        let wt = fx.agent_worktree();
        let inside = vec![liveness_key(&wt.path.join("src"))];
        let parent = vec![liveness_key(&fx.repo())];
        let between = vec![liveness_key(&fx.repo().join(".claude"))];
        let sibling = vec![liveness_key(&fx.repo().join(".claude/worktrees/agent-2"))];
        // A session in the folder holding the repository, like one opened in the home folder.
        let above = vec![liveness_key(&fx.root)];

        for cwds in [inside.clone(), parent.clone(), between] {
            let liveness = Liveness { session_cwds: Some(cwds), ..nobody() };
            assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);
        }
        let liveness = Liveness { session_cwds: Some(above), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Safe);
        let liveness = Liveness { process_cwds: Some(inside), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);

        // A process sitting in the main repo is not inside the worktree.
        let liveness = Liveness { session_cwds: Some(sibling), process_cwds: Some(parent) };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Safe);
    }

    #[test]
    fn live_session_above_a_worktree_kept_outside_its_repo_is_keep() {
        let fx = Fixture::new("outside");
        let wt = fx.worktree("../.claude-worktrees/repo/agent");
        assert_eq!(verdict(&fx.repo(), &wt, &nobody(), OLD).0, Verdict::Safe);
        let holder = vec![liveness_key(&fx.root.join(".claude-worktrees/repo"))];
        let liveness = Liveness { session_cwds: Some(holder), ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Keep);
    }

    #[test]
    fn unknown_liveness_is_never_safe() {
        let fx = Fixture::new("unknown");
        let wt = fx.agent_worktree();
        let liveness = Liveness { session_cwds: None, ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Review);
        let liveness = Liveness { process_cwds: None, ..nobody() };
        assert_eq!(verdict(&fx.repo(), &wt, &liveness, OLD).0, Verdict::Review);
    }

    #[test]
    fn scan_finds_linked_worktrees_without_modifying_them() {
        let fx = Fixture::new("scan");
        let wt = fx.agent_worktree();
        // Only the worktree rule runs here, so the remaining fields keep their defaults;
        // this also keeps the test compiling when `ScanConfig` gains fields.
        let config = ScanConfig {
            home: fx.root.join("home"),
            repo_roots: vec![fx.root.clone()],
            worktree_min_age: RECENT,
            ..ScanConfig::from_env().unwrap()
        };
        let found = scan(&config, &Liveness::capture(&config.home));
        assert_eq!(found.len(), 1);
        assert_eq!(normalize(&found[0].path), normalize(&wt.path));
        assert_eq!(found[0].verdict, Verdict::Review);
        assert!(wt.path.join(".gitignore").exists());
    }

    #[test]
    fn containing_finds_only_the_linked_worktree_around_a_folder() {
        let fx = Fixture::new("containing");
        let wt = fx.agent_worktree();
        fs::create_dir_all(wt.path.join("src/deep")).unwrap();
        let config = ScanConfig {
            home: fx.root.join("home"),
            repo_roots: vec![fx.root.clone()],
            worktree_min_age: Duration::ZERO,
            ..ScanConfig::from_env().unwrap()
        };
        for inside in [wt.path.clone(), wt.path.join("src/deep")] {
            let found = containing(&config, &inside).expect("worktree around the folder");
            assert_eq!(normalize(&found.path), normalize(&wt.path));
            assert_eq!(found.verdict, Verdict::Safe, "{}", found.reason);
        }
        assert!(containing(&config, &fx.repo()).is_none());
        assert!(containing(&config, &fx.root).is_none());
        // A repository outside the configured roots is never acted on.
        let elsewhere = ScanConfig { repo_roots: vec![fx.root.join("home")], ..config };
        assert!(containing(&elsewhere, &wt.path).is_none());
    }
}
