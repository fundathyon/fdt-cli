//! The system `git`, for what fdt does with the repo in the current folder:
//! finding the GitHub repo (and so the app) it belongs to, and creating and
//! pushing the tag of a version (`fdt create-version`).
//!
//! Also the rules Core applies to a version name: `image_tag` is Core's
//! `entities.VersionImageTag` (the name the image gets in the registry).

use crate::failure::{Failure, Kind, fail_hint};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The workflow file Core installs in the repo.
pub const WORKFLOW_PATH: &str = ".github/workflows/foundathyon.yml";

/// Longest image tag (OCI distribution), as Core cuts it.
const MAX_IMAGE_TAG: usize = 128;

fn command(dir: &Path, args: &[&str], prompt: bool) -> Result<Output> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(dir);
    if !prompt {
        // Without a terminal nobody can type a password: fail instead of hanging.
        cmd.env("GIT_TERMINAL_PROMPT", "0");
    }
    cmd.output().map_err(|e| {
        fail_hint(
            Kind::Error,
            format!("No se pudo ejecutar git ({e}): fdt usa el git del sistema."),
            "instala git y comprueba que está en el PATH (git --version)",
        )
    })
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_owned()
}

/// A git repository (its top folder).
#[derive(Debug, Clone)]
pub struct Repo {
    pub root: PathBuf,
    /// Whether git may ask for credentials on the terminal.
    prompt: bool,
}

impl Repo {
    /// The repository `cwd` is in, or `None` when it is in none (or there is no git).
    pub fn discover(cwd: &Path, prompt: bool) -> Option<Self> {
        let out = command(cwd, &["rev-parse", "--show-toplevel"], prompt).ok()?;
        if !out.status.success() {
            return None;
        }
        let root = stdout(&out);
        (!root.is_empty()).then(|| Self { root: PathBuf::from(root), prompt })
    }

    /// Like [`Repo::discover`], failing with exit 2 outside a repository.
    pub fn open(cwd: &Path, prompt: bool) -> Result<Self> {
        // Run git once on its own so a missing binary says so, not "not a repo".
        command(cwd, &["--version"], prompt)?;
        Self::discover(cwd, prompt).ok_or_else(|| {
            fail_hint(
                Kind::Usage,
                format!("{} no está dentro de un repositorio git.", cwd.display()),
                "ejecútalo en la carpeta del repo de la app (git clone …)",
            )
        })
    }

    fn output(&self, args: &[&str]) -> Result<Output> {
        command(&self.root, args, self.prompt)
    }

    /// stdout of a command that must succeed; otherwise an error with git's words.
    fn run(&self, args: &[&str], what: &str) -> Result<String> {
        let out = self.output(args)?;
        if out.status.success() {
            return Ok(stdout(&out));
        }
        Err(Failure::new(Kind::Error, format!("{what}: git {} falló: {}", args.join(" "), stderr(&out))).into())
    }

    /// stdout of a command, or `None` when it exits non-zero (a lookup that found nothing).
    fn lookup(&self, args: &[&str]) -> Result<Option<String>> {
        let out = self.output(args)?;
        Ok(out.status.success().then(|| stdout(&out)).filter(|s| !s.is_empty()))
    }

    /// The URL of `remote` as configured (`remote.<name>.url`), before any
    /// `insteadOf` rewriting: what names the repo on GitHub.
    pub fn remote_url(&self, remote: &str) -> Result<Option<String>> {
        self.lookup(&["config", "--get", &format!("remote.{remote}.url")])
    }

    /// The commit `rev` names (a sha, a branch, a tag, HEAD…).
    pub fn commit(&self, rev: &str) -> Result<Option<String>> {
        self.lookup(&["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{rev}^{{commit}}")])
    }

    /// Tracked files with changes not committed (untracked files do not count:
    /// they would not be in the tag either way, but neither are they lost).
    pub fn changes(&self) -> Result<Vec<String>> {
        let text = self.run(&["status", "--porcelain", "--untracked-files=no"], "no se pudo leer el estado del repo")?;
        Ok(text.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect())
    }

    /// Brings the branches and tags of `remote` up to date.
    pub fn fetch(&self, remote: &str) -> Result<()> {
        self.run(&["fetch", "--quiet", "--tags", "--no-recurse-submodules", remote], &format!("no se pudo leer el remoto {remote}"))
            .map(|_| ())
    }

    /// The branches of `remote` (after a fetch) that contain `commit`.
    pub fn remote_branches_with(&self, remote: &str, commit: &str) -> Result<Vec<String>> {
        let text = self.run(
            &["branch", "--remotes", "--contains", commit, "--format=%(refname)"],
            "no se pudo comprobar si el commit está subido",
        )?;
        let prefix = format!("refs/remotes/{remote}/");
        Ok(text
            .lines()
            .filter_map(|l| l.trim().strip_prefix(&prefix))
            .filter(|b| *b != "HEAD")
            .map(str::to_owned)
            .collect())
    }

    /// The commit the local tag `name` points at, if it exists.
    pub fn local_tag(&self, name: &str) -> Result<Option<String>> {
        self.lookup(&["rev-parse", "--verify", "--quiet", &format!("refs/tags/{name}^{{commit}}")])
    }

    /// The commit the tag `name` of `remote` points at, if it exists (asks the remote).
    pub fn remote_tag(&self, remote: &str, name: &str) -> Result<Option<String>> {
        let tag = format!("refs/tags/{name}");
        // The pattern of an annotated tag does not match its peeled line: ask for both.
        let text = self.run(&["ls-remote", "--tags", remote, &tag, &format!("{tag}^{{}}")], &format!("no se pudo leer los tags de {remote}"))?;
        Ok(peeled(&text, &tag))
    }

    /// An annotated tag on `commit`.
    pub fn create_tag(&self, name: &str, commit: &str, message: &str) -> Result<()> {
        let out = self.output(&["tag", "--annotate", "--message", message, name, commit])?;
        if out.status.success() {
            return Ok(());
        }
        let why = stderr(&out);
        let hint = if why.contains("user.email") || why.contains("tell me who you are") {
            "git necesita tu identidad para un tag anotado: git config user.name \"…\" && git config user.email \"…\" (en CI, con --global)"
        } else {
            "revisa el mensaje de git"
        };
        Err(Failure::new(Kind::Error, format!("No se pudo crear el tag {name}: {why}")).hint(hint).into())
    }

    pub fn delete_tag(&self, name: &str) -> Result<()> {
        self.run(&["tag", "--delete", name], &format!("no se pudo borrar el tag local {name}")).map(|_| ())
    }

    /// Pushes only the tag `name` (exact refspec: never other tags or branches).
    pub fn push_tag(&self, remote: &str, name: &str) -> Result<()> {
        let refspec = format!("refs/tags/{name}:refs/tags/{name}");
        let out = self.output(&["push", "--quiet", remote, &refspec])?;
        if out.status.success() {
            return Ok(());
        }
        Err(Failure::new(Kind::Error, format!("No se pudo subir el tag {name} a {remote}: {}", stderr(&out)))
            .hint(format!("comprueba que puedes hacer push a {remote} (git push {remote} {refspec})"))
            .into())
    }

    /// The content of `file` at `commit`, if it exists there.
    pub fn file_at(&self, commit: &str, file: &str) -> Result<Option<String>> {
        let out = self.output(&["show", &format!("{commit}:{file}")])?;
        Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    /// Whether git accepts `name` as a tag name.
    pub fn valid_tag_name(&self, name: &str) -> Result<bool> {
        Ok(self.output(&["check-ref-format", &format!("refs/tags/{name}")])?.status.success())
    }
}

/// The commit of `tag` in `git ls-remote` output: the peeled line (`^{}`) of
/// an annotated tag, or the tag line of a lightweight one.
pub fn peeled(ls_remote: &str, tag: &str) -> Option<String> {
    let mut plain = None;
    for line in ls_remote.lines() {
        let Some((sha, name)) = line.trim().split_once(char::is_whitespace) else { continue };
        let name = name.trim();
        if name == format!("{tag}^{{}}") {
            return Some(sha.to_owned());
        }
        if name == tag {
            plain = Some(sha.to_owned());
        }
    }
    plain
}

/// `owner/name` of a GitHub remote URL (https, ssh or scp-like), or `None`
/// for anything that is not on github.com.
pub fn github_repo(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = if let Some(r) = url.strip_prefix("git@github.com:") {
        r
    } else {
        let without_scheme = url.split_once("://").map(|(_, r)| r)?;
        let host_and_path = without_scheme.rsplit_once('@').map_or(without_scheme, |(_, r)| r);
        let (host, path) = host_and_path.split_once('/')?;
        let host = host.split(':').next().unwrap_or(host);
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
            return None;
        }
        path
    };
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

/// Core's `VersionImageTag`: every byte that is not a letter, digit, `_`, `.`
/// or `-` becomes `-`, the leading `.` and `-` go, and it is cut to 128 bytes.
/// `None` when nothing is left or it looks like a commit SHA (the tag every
/// build pushes): that is not a version.
pub fn image_tag(version: &str) -> Option<String> {
    let mapped: String = version
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-') { b as char } else { '-' })
        .collect();
    let mut tag = mapped.trim_start_matches(['.', '-']).to_owned();
    tag.truncate(MAX_IMAGE_TAG);
    let commit_like = tag.len() == 40 && tag.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (!tag.is_empty() && !commit_like).then_some(tag)
}

/// Prefix of the internal tags Core puts on deployed images that lost their
/// own tag, so the registry GC (`--delete-untagged`) keeps them:
/// `fd-keep-<64 hex of the digest>`. Never a version: a push with one deploys
/// nothing, and Core removes the tag when the image stops being deployed.
pub const PROTECTION_TAG_PREFIX: &str = "fd-keep-";

/// Whether `tag` (a version, or the image tag it becomes) is one of Core's
/// internal protection tags.
pub fn is_protection_tag(tag: &str) -> bool {
    let t = tag.trim();
    let sanitized = image_tag(t).unwrap_or_default();
    [t, sanitized.as_str()].iter().any(|x| x.get(..PROTECTION_TAG_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PROTECTION_TAG_PREFIX)))
}

/// What is wrong with `version` as the name of a new version, if anything.
/// Stricter than Core (which accepts any tag and sanitizes it): letters,
/// digits and `. _ - /`, starting with a letter or digit, up to 128, so the
/// git tag and the image tag read the same (only `/` becomes `-`).
pub fn version_problem(version: &str) -> Option<String> {
    if version.is_empty() {
        return Some("está vacía".into());
    }
    if version.len() > MAX_IMAGE_TAG {
        return Some(format!("tiene más de {MAX_IMAGE_TAG} caracteres"));
    }
    if !version.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Some("tiene que empezar por una letra o un dígito".into());
    }
    if let Some(c) = version.chars().find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))) {
        return Some(format!("lleva «{c}»: usa letras, dígitos y . _ - /"));
    }
    if version.contains("..") || version.contains("//") || version.ends_with(['.', '/']) || version.ends_with(".lock") {
        return Some("no es un nombre de tag válido para git (.., //, o termina en . / .lock)".into());
    }
    if image_tag(version).is_none() {
        return Some("parece un SHA de commit: eso no es una versión".into());
    }
    if is_protection_tag(version) {
        return Some(format!("{PROTECTION_TAG_PREFIX} es un prefijo interno de Foundathyon (protege imágenes desplegadas): un push con él no despliega nada"));
    }
    None
}

/// Whether a lone argument of `fdt deploy` reads as a version rather than a
/// service: `v1`, `1.2.0`, `release/1.2`… Service slugs never carry `.` or `/`.
pub fn looks_like_version(text: &str) -> bool {
    let t = text.trim();
    let after_v = t.strip_prefix(['v', 'V']).unwrap_or(t);
    after_v.starts_with(|c: char| c.is_ascii_digit()) || t.contains(['.', '/'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_tags_follow_core() {
        let cases = [
            ("v1.0.1", Some("v1.0.1")),
            ("1.0.0-rc.1", Some("1.0.0-rc.1")),
            ("release/1.2", Some("release-1.2")),
            ("1.0.0+build.7", Some("1.0.0-build.7")),
            ("-.-v2", Some("v2")),
            ("_internal", Some("_internal")),
            ("a b@c", Some("a-b-c")),
            ("ü", None),
            ("---", None),
            ("", None),
            ("4f2a9c1e4f2a9c1e4f2a9c1e4f2a9c1e4f2a9c1e", None),
        ];
        for (version, want) in cases {
            assert_eq!(image_tag(version).as_deref(), want, "{version}");
        }
        assert_eq!(image_tag(&"x".repeat(200)).unwrap().len(), 128);
        assert_eq!(image_tag(&"xy".repeat(20)).unwrap(), "xy".repeat(20), "40 characters that are not hex");
        for v in ["release/1.2", "a b@c", "-.-v2"] {
            let once = image_tag(v).unwrap();
            assert_eq!(image_tag(&once).unwrap(), once, "idempotent");
        }
    }

    #[test]
    fn new_versions_have_a_reasonable_name() {
        for ok in ["v1.0.1", "1.2.0-rc.1", "release/1.2", "v2", "2026.12.12", "build_7"] {
            assert_eq!(version_problem(ok), None, "{ok}");
        }
        for bad in ["", "-v1", ".v1", "v1 beta", "v1+build", "ü1", "v1..2", "v1/", "v1.", "a//b", "v1.lock", &"a".repeat(129)] {
            assert!(version_problem(bad).is_some(), "{bad}");
        }
        assert!(version_problem("4f2a9c1e4f2a9c1e4f2a9c1e4f2a9c1e4f2a9c1e").unwrap().contains("SHA"));
        assert!(version_problem(&format!("fd-keep-{}", "a".repeat(64))).unwrap().contains("fd-keep-"));
    }

    #[test]
    fn protection_tags_are_never_versions() {
        let hex = "0123456789abcdef".repeat(4);
        for tag in [format!("fd-keep-{hex}"), "fd-keep-x".into(), " FD-KEEP-abc".into(), "-fd-keep-abc".into()] {
            assert!(is_protection_tag(&tag), "{tag}");
        }
        for tag in ["v1.0.0", "fd-kee", "keep-fd-abc", "release/fd-keep-1", ""] {
            assert!(!is_protection_tag(tag), "{tag}");
        }
    }

    #[test]
    fn github_remotes_name_the_repo() {
        for url in [
            "git@github.com:acme/web.git",
            "https://github.com/acme/web.git",
            "https://github.com/acme/web",
            "https://x-access-token:abc@github.com/acme/web.git",
            "ssh://git@github.com/acme/web.git",
            "ssh://git@github.com:22/acme/web/",
        ] {
            assert_eq!(github_repo(url).as_deref(), Some("acme/web"), "{url}");
        }
        for url in ["/tmp/remote.git", "https://gitlab.com/acme/web.git", "https://github.com/acme", "https://github.com/acme/web/tree/main"] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    #[test]
    fn ls_remote_prefers_the_peeled_commit() {
        let annotated = "aaaa\trefs/tags/v1\nbbbb\trefs/tags/v1^{}\n";
        assert_eq!(peeled(annotated, "refs/tags/v1").as_deref(), Some("bbbb"));
        assert_eq!(peeled("cccc\trefs/tags/v1\n", "refs/tags/v1").as_deref(), Some("cccc"));
        assert_eq!(peeled("dddd\trefs/tags/v10\n", "refs/tags/v1"), None);
        assert_eq!(peeled("", "refs/tags/v1"), None);
    }

    #[test]
    fn versions_are_told_apart_from_service_slugs() {
        for v in ["v1.0.1", "1.2.0", "v2", "V3", "release/1.2", "nightly.3"] {
            assert!(looks_like_version(v), "{v}");
        }
        for s in ["api", "tienda-web-acme", "web-dev", "vault"] {
            assert!(!looks_like_version(s), "{s}");
        }
    }
}
