use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::time::Duration;

use saphyr_parser::{Event, Marker, Parser, ScalarStyle, Span};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::access::wire_enum;
use crate::branch::glob;

pub const FILE: &str = ".kibotos-ci.yml";
pub const MAX_FILE: usize = 64 * 1024;
pub const MAX_CHUNK: usize = 64 * 1024;
const MAX_JOBS: usize = 50;
const MAX_LINES: usize = 200;
const MAX_ENV: usize = 50;
const MAX_GLOBS: usize = 50;
const MAX_ERRORS: usize = 20;
const MAX_TEXT: usize = 255;
const MIN_TIMEOUT: Duration = Duration::from_mins(1);
const MAX_TIMEOUT: Duration = Duration::from_hours(2);
const DEFAULT_TIMEOUT: Duration = Duration::from_mins(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PipelineStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Canceled,
}

wire_enum!(PipelineStatus, "pipeline status", {
    Queued => "queued",
    Running => "running",
    Succeeded => "succeeded",
    Failed => "failed",
    Canceled => "canceled",
});

impl PipelineStatus {
    #[must_use]
    pub fn finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Canceled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Pending,
    Queued,
    Running,
    Succeeded,
    Failed,
    Canceled,
    Skipped,
}

wire_enum!(JobStatus, "job status", {
    Pending => "pending",
    Queued => "queued",
    Running => "running",
    Succeeded => "succeeded",
    Failed => "failed",
    Canceled => "canceled",
    Skipped => "skipped",
});

impl JobStatus {
    #[must_use]
    pub fn finished(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Canceled | Self::Skipped
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Push,
    PullRequest,
    Manual,
}

wire_enum!(Trigger, "trigger", {
    Push => "push",
    PullRequest => "pull_request",
    Manual => "manual",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub jobs: Vec<JobSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSpec {
    pub name: String,
    pub image: String,
    pub script: Vec<String>,
    pub needs: Vec<String>,
    pub only: Only,
    pub env: BTreeMap<String, String>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Only {
    pub branches: Vec<String>,
    pub pull_requests: bool,
}

impl Default for Only {
    fn default() -> Self {
        Self {
            branches: vec!["**".to_owned()],
            pull_requests: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConfigError {
    /// 1-based; null when the error has no position
    #[schema(required = true)]
    pub line: Option<u32>,
    /// 1-based; null when the error has no position
    #[schema(required = true)]
    pub column: Option<u32>,
    /// Where in the file, like `jobs.test.needs[0]`; empty for the whole file
    pub path: String,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(f, "line {line}, column {column}: ")?;
        }
        if !self.path.is_empty() {
            write!(f, "{}: ", self.path)?;
        }
        f.write_str(&self.message)
    }
}

impl ConfigError {
    fn at(marker: Marker, path: &str, message: impl Into<String>) -> Self {
        let number = |n: usize| u32::try_from(n).ok();
        Self {
            line: number(marker.line()),
            column: number(marker.col() + 1),
            path: path.to_owned(),
            message: message.into(),
        }
    }

    fn whole(path: &str, message: impl Into<String>) -> Self {
        Self {
            line: None,
            column: None,
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum On<'a> {
    Branch(&'a str),
    PullRequest,
}

impl Only {
    fn admits(&self, on: On<'_>) -> bool {
        match on {
            On::Branch(branch) => self.branches.iter().any(|pattern| glob(pattern, branch)),
            On::PullRequest => self.pull_requests,
        }
    }
}

struct Node<'a> {
    start: Marker,
    kind: Kind<'a>,
}

enum Kind<'a> {
    Scalar(Cow<'a, str>, ScalarStyle),
    List(Vec<Node<'a>>),
    Map(Vec<(Node<'a>, Node<'a>)>),
}

fn tree(text: &str) -> Result<Option<Node<'_>>, ConfigError> {
    let mut open: Vec<(Span, bool, Vec<Node<'_>>)> = Vec::new();
    let (mut root, mut documents) = (None, 0);
    for event in Parser::new_from_str(text) {
        let (event, span) = event.map_err(|err| ConfigError::at(*err.marker(), "", err.info()))?;
        let refuse = |message: &str| Err(ConfigError::at(span.start, "", message));
        let node = match event {
            Event::DocumentStart(_) => {
                documents += 1;
                if documents > 1 {
                    return refuse("only one YAML document is allowed");
                }
                continue;
            }
            Event::Alias(_) => return refuse("aliases are not allowed"),
            Event::Scalar(_, _, anchor, _)
            | Event::SequenceStart(anchor, _)
            | Event::MappingStart(anchor, _)
                if anchor > 0 =>
            {
                return refuse("anchors are not allowed");
            }
            Event::Scalar(_, _, _, Some(_))
            | Event::SequenceStart(_, Some(_))
            | Event::MappingStart(_, Some(_)) => return refuse("tags are not allowed"),
            Event::Scalar(value, style, _, None) => Node {
                start: span.start,
                kind: Kind::Scalar(value, style),
            },
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                open.push((span, matches!(event, Event::MappingStart(..)), Vec::new()));
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let Some((span, map, items)) = open.pop() else {
                    continue;
                };
                let kind = if map {
                    let mut items = items.into_iter();
                    let mut pairs = Vec::new();
                    while let (Some(key), Some(value)) = (items.next(), items.next()) {
                        pairs.push((key, value));
                    }
                    Kind::Map(pairs)
                } else {
                    Kind::List(items)
                };
                Node {
                    start: span.start,
                    kind,
                }
            }
            _ => continue,
        };
        match open.last_mut() {
            Some((_, _, items)) => items.push(node),
            None => root = Some(node),
        }
    }
    Ok(root)
}

fn plain_non_string(text: &str) -> bool {
    let number = text.bytes().any(|b| b.is_ascii_digit())
        && (text.parse::<f64>().is_ok()
            || text.starts_with("0x")
            || text.starts_with("0o")
            || text.parse::<i128>().is_ok());
    matches!(
        text,
        "" | "~"
            | "null"
            | "Null"
            | "NULL"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | ".inf"
            | "-.inf"
            | ".nan"
    ) || number
}

impl<'a> Node<'a> {
    fn string(&self) -> Option<&str> {
        match &self.kind {
            Kind::Scalar(text, ScalarStyle::Plain) if plain_non_string(text) => None,
            Kind::Scalar(text, _) => Some(text),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match &self.kind {
            Kind::Scalar(text, ScalarStyle::Plain) => match text.as_ref() {
                "true" | "True" | "TRUE" => Some(true),
                "false" | "False" | "FALSE" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    fn items(&self) -> Option<&[Node<'a>]> {
        match &self.kind {
            Kind::List(items) => Some(items),
            _ => None,
        }
    }
}

struct Errors(Vec<ConfigError>);

impl Errors {
    fn push(&mut self, error: ConfigError) {
        if self.0.len() < MAX_ERRORS {
            self.0.push(error);
        }
    }

    fn at(&mut self, node: &Node<'_>, path: &str, message: impl Into<String>) {
        self.push(ConfigError::at(node.start, path, message));
    }

    fn string<'n>(&mut self, node: &'n Node<'_>, path: &str) -> Option<&'n str> {
        let text = node.string();
        if text.is_none() {
            self.at(node, path, "must be a string");
        }
        text
    }

    fn text(&mut self, node: &Node<'_>, path: &str, max: usize) -> Option<String> {
        let text = self.string(node, path)?;
        if text.trim().is_empty() {
            self.at(node, path, "must not be empty");
        } else if text.chars().count() > max {
            self.at(node, path, format!("must be at most {max} characters"));
        } else if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            self.at(
                node,
                path,
                "must not contain whitespace or control characters",
            );
        } else {
            return Some(text.to_owned());
        }
        None
    }

    fn map<'n, 'a>(
        &mut self,
        node: &'n Node<'a>,
        path: &str,
        keys: &[&str],
    ) -> Vec<(&'n str, &'n Node<'a>)> {
        let Kind::Map(pairs) = &node.kind else {
            self.at(node, path, "must be a mapping");
            return Vec::new();
        };
        let mut seen: Vec<(&str, &Node<'_>)> = Vec::new();
        for (key, value) in pairs {
            let Some(name) = key.string() else {
                self.at(key, path, "keys must be strings");
                continue;
            };
            let here = join(path, name);
            if !keys.is_empty() && !keys.contains(&name) {
                self.at(
                    key,
                    &here,
                    format!("unknown key; expected {}", keys.join(", ")),
                );
            } else if seen.iter().any(|(seen, _)| *seen == name) {
                self.at(key, &here, "is listed twice");
            } else {
                seen.push((name, value));
            }
        }
        seen
    }

    fn strings(&mut self, node: &Node<'_>, path: &str, max: usize) -> Vec<String> {
        let Some(items) = node.items() else {
            self.at(node, path, "must be a list");
            return Vec::new();
        };
        if items.len() > max {
            self.at(node, path, format!("takes at most {max} entries"));
        }
        items
            .iter()
            .enumerate()
            .filter_map(|(n, item)| self.text(item, &format!("{path}[{n}]"), MAX_TEXT))
            .collect()
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 63
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn duration(text: &str) -> Option<Duration> {
    let mut total = 0u64;
    let mut digits = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        let value: u64 = digits.parse().ok()?;
        total = total.checked_add(value.checked_mul(unit)?)?;
        digits.clear();
    }
    (digits.is_empty() && !text.is_empty()).then(|| Duration::from_secs(total))
}

struct Parsed<'n, 'a> {
    spec: JobSpec,
    needs: Vec<&'n Node<'a>>,
    needs_node: Option<&'n Node<'a>>,
}

fn job<'n, 'a>(errors: &mut Errors, name: &str, node: &'n Node<'a>) -> Parsed<'n, 'a> {
    let path = format!("jobs.{name}");
    let fields = errors.map(
        node,
        &path,
        &["image", "script", "needs", "only", "env", "timeout"],
    );
    let field = |key: &str| fields.iter().find(|(name, _)| *name == key).map(|f| f.1);
    let mut parsed = Parsed {
        spec: JobSpec {
            name: name.to_owned(),
            image: String::new(),
            script: Vec::new(),
            needs: Vec::new(),
            only: Only::default(),
            env: BTreeMap::new(),
            timeout: DEFAULT_TIMEOUT,
        },
        needs: Vec::new(),
        needs_node: field("needs"),
    };
    let spec = &mut parsed.spec;
    match field("image") {
        Some(image) => {
            spec.image = errors
                .text(image, &join(&path, "image"), MAX_TEXT)
                .unwrap_or_default();
        }
        None => errors.at(node, &path, "image is required"),
    }
    match field("script") {
        Some(script) => spec.script = script_lines(errors, script, &join(&path, "script")),
        None => errors.at(node, &path, "script is required"),
    }
    if let Some(needs) = field("needs") {
        let here = join(&path, "needs");
        match needs.items() {
            Some(items) => {
                for (n, item) in items.iter().enumerate() {
                    let at = format!("{here}[{n}]");
                    let Some(need) = errors.string(item, &at) else {
                        continue;
                    };
                    if spec.needs.iter().any(|seen| seen == need) {
                        errors.at(item, &at, format!("\"{need}\" is listed twice"));
                        continue;
                    }
                    spec.needs.push(need.to_owned());
                    parsed.needs.push(item);
                }
            }
            None => errors.at(needs, &here, "must be a list"),
        }
    }
    if let Some(only) = field("only") {
        spec.only = self::only(errors, only, &join(&path, "only"));
    }
    if let Some(env) = field("env") {
        spec.env = self::env(errors, env, &join(&path, "env"));
    }
    if let Some(timeout) = field("timeout") {
        let here = join(&path, "timeout");
        match timeout.string().and_then(duration) {
            Some(value) if (MIN_TIMEOUT..=MAX_TIMEOUT).contains(&value) => spec.timeout = value,
            Some(_) => errors.at(timeout, &here, "must be 1m to 2h"),
            None => errors.at(timeout, &here, "must look like 90s, 20m or 1h30m"),
        }
    }
    parsed
}

fn only(errors: &mut Errors, node: &Node<'_>, path: &str) -> Only {
    let mut only = Only {
        branches: Vec::new(),
        pull_requests: false,
    };
    for (key, value) in errors.map(node, path, &["branches", "pull_requests"]) {
        let at = join(path, key);
        if key == "branches" {
            only.branches = errors.strings(value, &at, MAX_GLOBS);
        } else if let Some(flag) = value.boolean() {
            only.pull_requests = flag;
        } else {
            errors.at(value, &at, "must be true or false");
        }
    }
    only
}

fn env(errors: &mut Errors, node: &Node<'_>, path: &str) -> BTreeMap<String, String> {
    let vars = errors.map(node, path, &[]);
    if vars.len() > MAX_ENV {
        errors.at(node, path, format!("takes at most {MAX_ENV} variables"));
    }
    let mut env = BTreeMap::new();
    for (key, value) in vars {
        let at = join(path, key);
        if !valid_variable(key) {
            errors.at(value, &at, "names must match [A-Za-z_][A-Za-z0-9_]*");
        } else if key == "CI" || key.starts_with("KIBOTOS_") {
            errors.at(value, &at, "CI and KIBOTOS_* are set by kibotos");
        } else if let Some(text) = errors.string(value, &at) {
            if text.contains('\0') {
                errors.at(value, &at, "must not contain NUL");
            } else {
                env.insert(key.to_owned(), text.to_owned());
            }
        }
    }
    env
}

fn script_lines(errors: &mut Errors, node: &Node<'_>, path: &str) -> Vec<String> {
    let lines: Vec<(usize, &Node<'_>)> = match node.items() {
        Some(items) => items.iter().enumerate().collect(),
        None => vec![(0, node)],
    };
    let mut kept = Vec::new();
    for (n, line) in lines {
        let at = if node.items().is_some() {
            format!("{path}[{n}]")
        } else {
            path.to_owned()
        };
        match errors.string(line, &at) {
            Some(text) if text.trim().is_empty() => errors.at(line, &at, "must not be empty"),
            Some(text) if text.contains('\0') => errors.at(line, &at, "must not contain NUL"),
            Some(text) => kept.push(text.to_owned()),
            None => {}
        }
    }
    if kept.is_empty() && node.items().is_some_and(<[_]>::is_empty) {
        errors.at(node, path, "must not be empty");
    }
    if kept.len() > MAX_LINES {
        errors.at(node, path, format!("takes at most {MAX_LINES} lines"));
    }
    kept
}

pub fn parse(text: &str) -> Result<Config, Vec<ConfigError>> {
    if text.len() > MAX_FILE {
        return Err(vec![ConfigError::whole("", "the file is over 64 KiB")]);
    }
    let root = match tree(text) {
        Ok(Some(root)) => root,
        Ok(None) => return Err(vec![ConfigError::whole("jobs", "jobs is required")]),
        Err(err) => return Err(vec![err]),
    };
    let mut errors = Errors(Vec::new());
    let top = errors.map(&root, "", &["jobs"]);
    let Some((_, jobs)) = top.first() else {
        if errors.0.is_empty() {
            errors.at(&root, "jobs", "jobs is required");
        }
        return Err(errors.0);
    };
    let entries = errors.map(jobs, "jobs", &[]);
    if entries.is_empty() && errors.0.is_empty() {
        errors.at(jobs, "jobs", "must list at least one job");
    }
    if entries.len() > MAX_JOBS {
        errors.at(jobs, "jobs", format!("takes at most {MAX_JOBS} jobs"));
    }
    let mut parsed = Vec::with_capacity(entries.len());
    for (name, node) in &entries {
        if !valid_name(name) {
            errors.at(
                node,
                &join("jobs", name),
                "job names must match [A-Za-z0-9][A-Za-z0-9._-]{0,62}",
            );
        }
        parsed.push(job(&mut errors, name, node));
    }
    let index: HashMap<&str, usize> = parsed
        .iter()
        .enumerate()
        .map(|(n, job)| (job.spec.name.as_str(), n))
        .collect();
    let mut needs = Vec::with_capacity(parsed.len());
    for job in &parsed {
        let mut found = Vec::new();
        for (n, (need, node)) in job.spec.needs.iter().zip(&job.needs).enumerate() {
            match index.get(need.as_str()) {
                Some(&at) => found.push(at),
                None => errors.at(
                    node,
                    &format!("jobs.{}.needs[{n}]", job.spec.name),
                    format!("unknown job \"{need}\""),
                ),
            }
        }
        needs.push(found);
    }
    if let Some(cycle) = cycle(&needs) {
        let first = &parsed[cycle[0]];
        let names: Vec<&str> = cycle
            .iter()
            .map(|&n| parsed[n].spec.name.as_str())
            .collect();
        let path = format!("jobs.{}.needs", first.spec.name);
        let message = format!("{} → {} is a cycle", names.join(" → "), names[0]);
        match first.needs_node {
            Some(node) => errors.at(node, &path, message),
            None => errors.push(ConfigError::whole(&path, message)),
        }
    }
    if errors.0.is_empty() {
        Ok(Config {
            jobs: parsed.into_iter().map(|job| job.spec).collect(),
        })
    } else {
        Err(errors.0)
    }
}

fn cycle(needs: &[Vec<usize>]) -> Option<Vec<usize>> {
    fn visit(at: usize, needs: &[Vec<usize>], state: &mut [u8], path: &mut Vec<usize>) -> bool {
        state[at] = 1;
        path.push(at);
        for &next in &needs[at] {
            if state[next] == 1 {
                let from = path.iter().position(|&n| n == next).unwrap_or(0);
                path.drain(..from);
                return true;
            }
            if state[next] == 0 && visit(next, needs, state, path) {
                return true;
            }
        }
        state[at] = 2;
        path.pop();
        false
    }
    let mut state = vec![0u8; needs.len()];
    let mut path = Vec::new();
    (0..needs.len()).find_map(|start| {
        (state[start] == 0 && visit(start, needs, &mut state, &mut path)).then(|| path.clone())
    })
}

pub fn select<'a>(config: &'a Config, on: On<'_>) -> Result<Vec<&'a JobSpec>, ConfigError> {
    let chosen: Vec<&JobSpec> = config
        .jobs
        .iter()
        .filter(|job| job.only.admits(on))
        .collect();
    for job in &chosen {
        if let Some(need) = job
            .needs
            .iter()
            .find(|need| !chosen.iter().any(|other| &other.name == *need))
        {
            let trigger = match on {
                On::Branch(branch) => format!("a push to {branch}"),
                On::PullRequest => "a pull request".to_owned(),
            };
            return Err(ConfigError::whole(
                &format!("jobs.{}.needs", job.name),
                format!("needs \"{need}\", which does not run on {trigger}"),
            ));
        }
    }
    Ok(chosen)
}

pub fn advance(jobs: &mut [(JobStatus, Vec<usize>)]) -> PipelineStatus {
    loop {
        let mut changed = false;
        for at in 0..jobs.len() {
            if jobs[at].0 != JobStatus::Pending {
                continue;
            }
            let needs: Vec<JobStatus> = jobs[at].1.iter().map(|&n| jobs[n].0).collect();
            jobs[at].0 = if needs.contains(&JobStatus::Canceled) {
                JobStatus::Canceled
            } else if needs
                .iter()
                .any(|need| matches!(need, JobStatus::Failed | JobStatus::Skipped))
            {
                JobStatus::Skipped
            } else if needs.iter().all(|&need| need == JobStatus::Succeeded) {
                JobStatus::Queued
            } else {
                continue;
            };
            changed = true;
        }
        if !changed {
            break;
        }
    }
    let has = |status| jobs.iter().any(|job| job.0 == status);
    if jobs.iter().all(|job| job.0.finished()) {
        if has(JobStatus::Failed) {
            PipelineStatus::Failed
        } else if has(JobStatus::Canceled) {
            PipelineStatus::Canceled
        } else {
            PipelineStatus::Succeeded
        }
    } else if jobs
        .iter()
        .any(|job| job.0 == JobStatus::Running || job.0.finished())
    {
        PipelineStatus::Running
    } else {
        PipelineStatus::Queued
    }
}

#[must_use]
pub fn combine(newest_per_ref: &[PipelineStatus]) -> Option<PipelineStatus> {
    [
        PipelineStatus::Failed,
        PipelineStatus::Canceled,
        PipelineStatus::Running,
        PipelineStatus::Queued,
        PipelineStatus::Succeeded,
    ]
    .into_iter()
    .find(|status| newest_per_ref.contains(status))
}

#[must_use]
pub fn stages(needs: &[Vec<usize>]) -> Vec<u32> {
    let mut stage: Vec<Option<u32>> = vec![None; needs.len()];
    for _ in 0..=needs.len() {
        for at in 0..needs.len() {
            if stage[at].is_some() {
                continue;
            }
            let deps: Option<Vec<u32>> = needs[at]
                .iter()
                .map(|&n| stage.get(n).copied().flatten())
                .collect();
            if let Some(deps) = deps {
                stage[at] = Some(deps.into_iter().max().map_or(0, |deepest| deepest + 1));
            }
        }
    }
    stage.into_iter().map(Option::unwrap_or_default).collect()
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[must_use]
pub fn script(lines: &[String]) -> String {
    let mut out = String::from("set -e\n");
    for line in lines {
        let _ = write!(out, "printf '$ %s\\n' {}\n{line}\n", quote(line));
    }
    out
}

#[must_use]
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' | '\t' => out.push(c),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\u{1b}' => match chars.next() {
                Some('[') => skip_csi(&mut chars),
                Some(']' | 'P' | 'X' | '^' | '_') => skip_string(&mut chars),
                Some('\u{20}'..='\u{2f}') => {
                    for c in chars.by_ref() {
                        if ('\u{30}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\u{9b}' => skip_csi(&mut chars),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn skip_csi(chars: &mut impl Iterator<Item = char>) {
    for c in chars.by_ref() {
        if ('\u{40}'..='\u{7e}').contains(&c) {
            break;
        }
    }
}

fn skip_string(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>) {
    while let Some(c) = chars.next() {
        if c == '\u{7}' || c == '\u{9c}' {
            break;
        }
        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
            chars.next();
            break;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Claim {
    pub job: ClaimedJob,
    /// owner/name
    pub repo: String,
    pub pipeline: ClaimedPipeline,
    #[serde(with = "time::serde::rfc3339")]
    pub lease_expires_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClaimedJob {
    pub id: i64,
    /// Send it with every call about this job; 1 on the first claim, 2 after a lost lease
    pub attempt: i32,
    pub name: String,
    pub image: String,
    /// A shell script for `sh -c`; it echoes each line before running it
    pub script: String,
    /// The job's variables plus CI and KIBOTOS_*
    pub env: BTreeMap<String, String>,
    pub timeout_secs: i32,
    /// The seq of the first log chunk to send
    pub next_seq: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClaimedPipeline {
    pub id: i64,
    #[serde(rename = "ref")]
    pub refname: String,
    pub commit_sha: String,
    pub trigger: Trigger,
    /// Pull request number
    #[schema(required = true)]
    pub pull: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Heartbeat {
    pub attempt: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Lease {
    #[serde(with = "time::serde::rfc3339")]
    pub lease_expires_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogRequest {
    pub attempt: i32,
    #[schema(minimum = 0)]
    pub seq: i32,
    /// At most 64 KiB; control characters and ANSI escapes are dropped
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogReceipt {
    /// The log reached 4 MiB; later chunks are dropped
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Finish {
    pub attempt: i32,
    /// 0 succeeds the job; any other code, or null for a timeout or an engine error, fails it
    #[schema(required = true)]
    pub exit_code: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors(text: &str) -> Vec<String> {
        parse(text)
            .expect_err(text)
            .into_iter()
            .map(|err| err.to_string())
            .collect()
    }

    fn one(text: &str) -> String {
        let all = errors(text);
        assert_eq!(all.len(), 1, "{all:?}");
        all.into_iter().next().unwrap()
    }

    const SAMPLE: &str = "\
jobs:
  build:
    image: alpine:3.22
    script: [./configure, make]
    timeout: 20m
    env: {MODE: release}
    only: {branches: [main, \"release/**\"], pull_requests: true}
  test:
    image: alpine:3.22
    needs: [build]
    script: [make test]
";

    #[test]
    fn the_sample_parses_in_file_order_with_defaults() {
        let config = parse(SAMPLE).unwrap();
        let [build, test] = config.jobs.as_slice() else {
            panic!("{config:?}");
        };
        assert_eq!(build.name, "build");
        assert_eq!(build.image, "alpine:3.22");
        assert_eq!(build.script, ["./configure", "make"]);
        assert_eq!(build.timeout, Duration::from_mins(20));
        assert_eq!(build.env["MODE"], "release");
        assert_eq!(
            build.only,
            Only {
                branches: vec!["main".into(), "release/**".into()],
                pull_requests: true
            }
        );
        assert_eq!(test.needs, ["build"]);
        assert_eq!(test.only, Only::default());
        assert_eq!(test.timeout, Duration::from_mins(30));
        assert_eq!(
            parse("jobs:\n  a:\n    image: x\n    script: make\n")
                .unwrap()
                .jobs[0]
                .script,
            ["make"]
        );
    }

    #[test]
    fn errors_name_line_column_and_path() {
        assert_eq!(
            one(&SAMPLE.replace("needs: [build]", "needs: [biuld]")),
            "line 10, column 13: jobs.test.needs[0]: unknown job \"biuld\""
        );
        assert_eq!(
            one(
                "jobs:\n  a:\n    image: x\n    script: [x]\n    needs: [b]\n  b:\n    image: x\n    script: [x]\n    needs: [a]\n"
            ),
            "line 5, column 12: jobs.a.needs: a → b → a is a cycle"
        );
        assert_eq!(
            one("jobs:\n  a:\n    image: x\n    script: [x]\n    needs: [a]\n"),
            "line 5, column 12: jobs.a.needs: a → a is a cycle"
        );
        assert_eq!(
            one("jobs:\n  a:\n    image: x\n    script: [x]\n    imgae: y\n"),
            "line 5, column 5: jobs.a.imgae: unknown key; expected image, script, needs, only, env, timeout"
        );
        assert_eq!(
            one("jobz: {}\n"),
            "line 1, column 1: jobz: unknown key; expected jobs"
        );
    }

    #[test]
    fn anchors_aliases_tags_and_documents_are_refused() {
        for (text, want) in [
            ("jobs: &x {}\n", "anchors are not allowed"),
            (
                "a: &x [1]\njobs:\n  j: {image: x, script: *x}\n",
                "anchors are not allowed",
            ),
            ("jobs: !!map {}\n", "tags are not allowed"),
            (
                "jobs: {}\n---\njobs: {}\n",
                "only one YAML document is allowed",
            ),
            ("jobs: [\n", "while parsing"),
        ] {
            let all = errors(text);
            assert!(all[0].contains(want), "{text:?}: {all:?}");
        }
        assert!(errors("jobs: {j: *x}\n")[0].contains("line 1"));
    }

    #[test]
    fn each_limit_is_enforced() {
        let job = |body: &str| format!("jobs:\n  a:\n    image: x\n    script: [x]\n{body}");
        let cases = [
            (String::new(), "jobs is required"),
            ("jobs: {}\n".to_owned(), "must list at least one job"),
            ("jobs: [a]\n".to_owned(), "jobs: must be a mapping"),
            (
                "jobs:\n  a: {script: [x]}\n".to_owned(),
                "jobs.a: image is required",
            ),
            (
                "jobs:\n  a: {image: x}\n".to_owned(),
                "jobs.a: script is required",
            ),
            (
                "jobs:\n  -bad: {image: x, script: [x]}\n".to_owned(),
                "job names must match",
            ),
            (
                "jobs:\n  a: {image: 'x y', script: [x]}\n".to_owned(),
                "jobs.a.image: must not contain whitespace",
            ),
            (
                "jobs:\n  a: {image: x, script: []}\n".to_owned(),
                "jobs.a.script: must not be empty",
            ),
            (
                job("    timeout: 30s\n"),
                "jobs.a.timeout: must be 1m to 2h",
            ),
            (job("    timeout: 3h\n"), "jobs.a.timeout: must be 1m to 2h"),
            (job("    timeout: soon\n"), "must look like 90s"),
            (
                job("    env: {CI: 'no'}\n"),
                "CI and KIBOTOS_* are set by kibotos",
            ),
            (job("    env: {KIBOTOS_X: y}\n"), "CI and KIBOTOS_*"),
            (job("    env: {1X: y}\n"), "names must match"),
            (job("    env: {X: 1}\n"), "jobs.a.env.X: must be a string"),
            (
                job("    only: {pull_requests: yes}\n"),
                "must be true or false",
            ),
            (
                job("    only: {tags: [v1]}\n"),
                "jobs.a.only.tags: unknown key",
            ),
            (job("    needs: [a, a]\n"), "is listed twice"),
            (
                "jobs:\n  a: {image: x, script: [x]}\n  a: {image: x, script: [x]}\n".to_owned(),
                "jobs.a: is listed twice",
            ),
            ("x".repeat(MAX_FILE + 1), "the file is over 64 KiB"),
        ];
        for (text, want) in cases {
            let all = errors(&text);
            assert!(
                all.iter().any(|err| err.contains(want)),
                "{text:?}: {all:?}"
            );
        }
        let many = |n: usize, item: &str| vec![item; n].join(", ");
        for (text, want) in [
            (
                format!(
                    "jobs:\n{}",
                    (0..=MAX_JOBS)
                        .map(|n| format!("  j{n}: {{image: x, script: [x]}}\n"))
                        .collect::<Vec<_>>()
                        .concat()
                ),
                "takes at most 50 jobs",
            ),
            (
                job(&format!(
                    "    only: {{branches: [{}]}}\n",
                    many(MAX_GLOBS + 1, "m")
                )),
                "takes at most 50 entries",
            ),
            (
                format!(
                    "jobs:\n  a: {{image: x, script: [{}]}}\n",
                    many(MAX_LINES + 1, "x")
                ),
                "takes at most 200 lines",
            ),
            (
                job(&format!(
                    "    env: {{{}}}\n",
                    (0..=MAX_ENV)
                        .map(|n| format!("V{n}: x"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                "takes at most 50 variables",
            ),
        ] {
            let all = errors(&text);
            assert!(all.iter().any(|err| err.contains(want)), "{want}: {all:?}");
        }
    }

    #[test]
    fn errors_stop_at_twenty() {
        let text = format!(
            "jobs:\n{}",
            (0..30)
                .map(|n| format!("  j{n}: {{script: [x]}}\n"))
                .collect::<Vec<_>>()
                .concat()
        );
        assert_eq!(errors(&text).len(), MAX_ERRORS);
    }

    #[test]
    fn select_follows_only_and_refuses_a_need_left_out() {
        let config = parse(SAMPLE).unwrap();
        let names = |on| -> Vec<&str> {
            select(&config, on)
                .unwrap()
                .iter()
                .map(|job| job.name.as_str())
                .collect()
        };
        assert_eq!(names(On::Branch("main")), ["build", "test"]);
        assert_eq!(names(On::Branch("release/1.0")), ["build", "test"]);
        let err = select(&config, On::Branch("feature")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "jobs.test.needs: needs \"build\", which does not run on a push to feature"
        );
        assert_eq!(names(On::PullRequest), ["build"]);

        let plain = parse("jobs:\n  a: {image: x, script: [x]}\n").unwrap();
        assert_eq!(select(&plain, On::Branch("any/thing")).unwrap().len(), 1);
        assert_eq!(select(&plain, On::PullRequest).unwrap().len(), 0);
        let prs =
            parse("jobs:\n  a: {image: x, script: [x], only: {pull_requests: true}}\n").unwrap();
        assert_eq!(select(&prs, On::Branch("main")).unwrap().len(), 0);
        assert_eq!(select(&prs, On::PullRequest).unwrap().len(), 1);
    }

    #[test]
    fn glob_matches_whole_branch_names() {
        for (pattern, branch, want) in [
            ("main", "main", true),
            ("main", "x/main", false),
            ("release/**", "release/1.0/rc", true),
            ("release/*", "release/1.0", true),
            ("release/*", "release/1.0/rc", false),
            ("**", "a/b/c", true),
            ("feat-*", "feat-x", true),
            ("feat-?", "feat-xy", false),
        ] {
            assert_eq!(glob(pattern, branch), want, "{pattern} {branch}");
        }
    }

    use JobStatus::{Canceled, Failed, Pending, Queued, Running, Skipped, Succeeded};

    fn run(jobs: &[(JobStatus, &[usize])]) -> (Vec<JobStatus>, PipelineStatus) {
        let mut jobs: Vec<(JobStatus, Vec<usize>)> =
            jobs.iter().map(|(s, n)| (*s, n.to_vec())).collect();
        let status = advance(&mut jobs);
        (jobs.into_iter().map(|job| job.0).collect(), status)
    }

    #[test]
    fn advance_queues_skips_and_cancels_to_a_fixpoint() {
        let chain: [&[usize]; 3] = [&[], &[0], &[1]];
        let cases = [
            (
                [Pending, Pending, Pending],
                [Queued, Pending, Pending],
                PipelineStatus::Queued,
            ),
            (
                [Running, Pending, Pending],
                [Running, Pending, Pending],
                PipelineStatus::Running,
            ),
            (
                [Succeeded, Pending, Pending],
                [Succeeded, Queued, Pending],
                PipelineStatus::Running,
            ),
            (
                [Failed, Pending, Pending],
                [Failed, Skipped, Skipped],
                PipelineStatus::Failed,
            ),
            (
                [Canceled, Pending, Pending],
                [Canceled, Canceled, Canceled],
                PipelineStatus::Canceled,
            ),
            (
                [Succeeded, Succeeded, Succeeded],
                [Succeeded, Succeeded, Succeeded],
                PipelineStatus::Succeeded,
            ),
            (
                [Succeeded, Failed, Pending],
                [Succeeded, Failed, Skipped],
                PipelineStatus::Failed,
            ),
            (
                [Succeeded, Canceled, Pending],
                [Succeeded, Canceled, Canceled],
                PipelineStatus::Canceled,
            ),
            (
                [Queued, Pending, Pending],
                [Queued, Pending, Pending],
                PipelineStatus::Queued,
            ),
        ];
        for (from, want, status) in cases {
            let jobs: Vec<(JobStatus, &[usize])> = from.into_iter().zip(chain).collect();
            assert_eq!(run(&jobs), (want.to_vec(), status), "{from:?}");
        }
        assert_eq!(
            run(&[(Failed, &[]), (Canceled, &[]), (Pending, &[0, 1])]),
            (vec![Failed, Canceled, Canceled], PipelineStatus::Failed)
        );
        assert_eq!(
            run(&[(Succeeded, &[]), (Running, &[]), (Pending, &[0, 1])]),
            (vec![Succeeded, Running, Pending], PipelineStatus::Running)
        );
    }

    #[test]
    fn combine_reports_the_worst_newest_status() {
        use PipelineStatus as P;
        assert_eq!(combine(&[]), None);
        assert_eq!(combine(&[P::Succeeded, P::Succeeded]), Some(P::Succeeded));
        assert_eq!(combine(&[P::Succeeded, P::Queued]), Some(P::Queued));
        assert_eq!(combine(&[P::Queued, P::Running]), Some(P::Running));
        assert_eq!(combine(&[P::Running, P::Canceled]), Some(P::Canceled));
        assert_eq!(
            combine(&[P::Canceled, P::Failed, P::Succeeded]),
            Some(P::Failed)
        );
    }

    #[test]
    fn stages_are_the_longest_path_depth() {
        assert_eq!(
            stages(&[vec![], vec![0], vec![0], vec![1, 2], vec![0, 3], vec![]]),
            [0, 1, 1, 2, 3, 0]
        );
    }

    #[test]
    fn script_echoes_each_line_quoted() {
        assert_eq!(
            script(&["echo 'hi' $HOME".to_owned(), "make".to_owned()]),
            "set -e\nprintf '$ %s\\n' 'echo '\\''hi'\\'' $HOME'\necho 'hi' $HOME\nprintf '$ %s\\n' 'make'\nmake\n"
        );
    }

    #[test]
    fn clean_drops_escapes_and_controls() {
        let cases = [
            ("\u{1b}[1;31mred\u{1b}[0m\n", "red\n"),
            ("a\u{1b}]0;title\u{7}b", "ab"),
            ("a\u{1b}]8;;http://x\u{1b}\\b", "ab"),
            ("progress 1\rprogress 2\r\n", "progress 1\nprogress 2\n"),
            ("tab\tbell\u{7}nul\0del\u{7f}", "tab\tbellnuldel"),
            ("cut \u{1b}[3", "cut "),
            ("c1 \u{9b}2Jok", "c1 ok"),
            ("ünïcödé ✓", "ünïcödé ✓"),
            ("\u{1b}(Bx", "x"),
        ];
        for (text, want) in cases {
            assert_eq!(clean(text), want, "{text:?}");
        }
    }

    #[test]
    fn enums_match_their_wire_text() {
        macro_rules! check {
            ($($value:expr),+) => {$(
                assert_eq!(serde_json::to_value($value).unwrap(), $value.as_str());
                assert_eq!($value.as_str().parse(), Ok($value));
            )+};
        }
        check!(
            PipelineStatus::Queued,
            PipelineStatus::Running,
            PipelineStatus::Succeeded,
            PipelineStatus::Failed,
            PipelineStatus::Canceled
        );
        check!(
            Pending, Queued, Running, Succeeded, Failed, Canceled, Skipped
        );
        check!(Trigger::Push, Trigger::PullRequest, Trigger::Manual);
    }
}
