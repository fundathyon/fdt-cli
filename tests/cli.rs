//! End-to-end tests: the real `fdt` binary against a mock Core (wiremock).
//! No terminal, so output is JSON and nothing prompts.

use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "fdt_tok1_S3cr3tValueThatMustNotLeak";
const ORG: &str = "11111111-1111-1111-1111-111111111111";
const SVC: &str = "22222222-2222-2222-2222-222222222222";
const PROJECT: &str = "33333333-3333-3333-3333-333333333333";
const DB: &str = "44444444-4444-4444-4444-444444444444";

struct Env {
    home: TempDir,
    cwd: TempDir,
    server: MockServer,
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}\nstderr: {}", self.stdout, self.stderr))
    }

    /// The JSON error: the last block of stderr (progress messages may come before it).
    fn error(&self) -> Value {
        let start = self.stderr.rfind("\n{").map_or(0, |i| i + 1);
        serde_json::from_str::<Value>(&self.stderr[start..]).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr))["error"].clone()
    }

    fn all(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

fn ok(data: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"success": true, "status_code": 200, "data": data}))
}

fn err(status: u16, scope: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({
        "success": false, "status_code": status,
        "error": {"code": status, "message": format!("falló {scope}"), "scope": scope}
    }))
}

impl Env {
    async fn new() -> Self {
        Self {
            home: TempDir::new().unwrap(),
            cwd: TempDir::new().unwrap(),
            server: MockServer::start().await,
        }
    }

    /// Mocks the user's single organization.
    async fn with_org(self) -> Self {
        Mock::given(method("GET"))
            .and(path("/users/me/has-organization"))
            .respond_with(ok(json!({"has_organization": true, "user_registered": true,
                "organizations": [{"id": ORG, "name": "Acme", "roles": ["owner"]}]})))
            .mount(&self.server)
            .await;
        self
    }

    async fn with_service(self) -> Self {
        Mock::given(method("GET"))
            .and(path(format!("/organizations/{ORG}/deploy/services")))
            .respond_with(ok(json!([{"id": SVC, "slug": "api", "name": "API", "status": "live",
                "url": "https://api-acme.foundathyon.dev", "app_id": "app1", "latest_deployment": null}])))
            .mount(&self.server)
            .await;
        self
    }

    async fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, &[("FDT_TOKEN", TOKEN)], None).await
    }

    async fn run_with(&self, args: &[&str], vars: &[(&str, &str)], stdin: Option<&str>) -> Run {
        self.run_in(self.cwd.path(), args, vars, stdin).await
    }

    async fn run_in(&self, dir: &Path, args: &[&str], vars: &[(&str, &str)], stdin: Option<&str>) -> Run {
        use tokio::io::AsyncWriteExt;
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_fdt"));
        cmd.args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("FDT_HOME", self.home.path().join(".fdt"))
            .env("FDT_API_URL", self.server.uri())
            .env("FDT_NO_KEYRING", "1")
            .env("FDT_POLL_UNIT_MS", "5")
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (k, v) in vars {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            input.write_all(text.as_bytes()).await.unwrap();
        }
        drop(input);
        let out = child.wait_with_output().await.unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }
}

async fn mount_device_code(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/cli/device/code"))
        .respond_with(ok(json!({
            "device_code": "dev-123", "user_code": "ABCD-EFGH",
            "verification_uri": "https://app.foundathyon.com/cli",
            "verification_uri_complete": "https://app.foundathyon.com/cli?code=ABCD-EFGH",
            "expires_in": 600, "interval": 1,
        })))
        .expect(1)
        .mount(server)
        .await;
}

// ---------------------------------------------------------------- login

#[tokio::test]
async fn device_login_waits_through_pending_and_slow_down_then_saves_the_token() {
    let env = Env::new().await;
    mount_device_code(&env.server).await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .and(body_json(json!({"device_code": "dev-123"})))
        .respond_with(err(400, "cli.authorization_pending"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(err(400, "cli.slow_down"))
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ok(json!({
            "token": TOKEN, "token_id": "tok1", "kind": "session", "expires_at": "2027-02-21T00:00:00Z",
            "user": {"id": "u1", "email": "ana@acme.dev", "name": "Ana"},
        })))
        .with_priority(3)
        .mount(&env.server)
        .await;

    let run = env.run_with(&["login"], &[], None).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["user"]["email"], "ana@acme.dev");
    assert_eq!(out["token"]["kind"], "session");
    assert_eq!(out["store"], "file");
    assert!(run.stderr.contains("ABCD-EFGH"), "shows the user code: {}", run.stderr);
    assert!(!run.all().contains("S3cr3t"), "the token never reaches the output");
    let requests = env.server.received_requests().await.unwrap();
    assert_eq!(requests.iter().filter(|r| r.url.path() == "/cli/device/token").count(), 3);
    let code_request = requests.iter().find(|r| r.url.path() == "/cli/device/code").unwrap();
    let body: Value = serde_json::from_slice(&code_request.body).unwrap();
    assert!(body["client_name"].as_str().unwrap().starts_with("fdt "));
    assert!(code_request.headers.get("user-agent").unwrap().to_str().unwrap().starts_with("fdt/"));

    // Saved with mode 0600 and used by the next command.
    let creds = env.home.path().join(".fdt/credentials.toml");
    assert!(std::fs::read_to_string(&creds).unwrap().contains(TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&creds).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let config = std::fs::read_to_string(env.home.path().join(".fdt/config.toml")).unwrap();
    assert!(!config.contains("S3cr3t"), "config.toml never holds the token");
    Mock::given(method("GET"))
        .and(path("/cli/whoami"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ok(json!({"user": {"id": "u1", "email": "ana@acme.dev", "name": "Ana"},
            "token": {"id": "tok1", "name": "fdt login", "kind": "session", "level": null}})))
        .mount(&env.server)
        .await;
    let who = env.run_with(&["whoami"], &[], None).await;
    assert_eq!(who.code, 0, "{}", who.stderr);
    assert_eq!(who.json()["user"]["email"], "ana@acme.dev");
    assert_eq!(who.json()["token_source"], "file");
}

#[tokio::test]
async fn device_login_denied_exits_3() {
    let env = Env::new().await;
    mount_device_code(&env.server).await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(err(400, "cli.access_denied"))
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login"], &[], None).await;
    assert_eq!(run.code, 3, "{}", run.stderr);
    assert_eq!(run.error()["kind"], "login_failed");
    assert!(!env.home.path().join(".fdt/credentials.toml").exists());
}

#[tokio::test]
async fn device_login_expired_exits_3() {
    let env = Env::new().await;
    mount_device_code(&env.server).await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(err(400, "cli.expired_token"))
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login"], &[], None).await;
    assert_eq!(run.code, 3);
    assert_eq!(run.error()["hint"], "fdt login");
}

#[tokio::test]
async fn device_login_refuses_no_input() {
    let env = Env::new().await;
    let run = env.run_with(&["login", "--no-input"], &[], None).await;
    assert_eq!(run.code, 2);
    assert_eq!(run.error()["kind"], "missing_input");
}

#[tokio::test]
async fn login_with_token_from_stdin_checks_it_first() {
    let env = Env::new().await;
    Mock::given(method("GET"))
        .and(path("/cli/whoami"))
        .respond_with(err(401, "cli.invalid_token"))
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login", "--with-token"], &[], Some("fdt_bad_tokenvalue\n")).await;
    assert_eq!(run.code, 3);
    assert!(!env.home.path().join(".fdt/credentials.toml").exists(), "a rejected token is not saved");
    assert!(!run.all().contains("tokenvalue"));
}

#[tokio::test]
async fn scoped_token_login_becomes_the_org_credential() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path("/cli/whoami"))
        .respond_with(ok(json!({"user": {"id": "u1", "email": "ci@acme.dev", "name": "CI"},
            "token": {"id": "tok9", "name": "ci", "kind": "scoped", "level": "deploy", "organization_id": ORG}})))
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login", "--with-token"], &[], Some(TOKEN)).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["scope"], ORG);
    let config = std::fs::read_to_string(env.home.path().join(".fdt/config.toml")).unwrap();
    assert!(config.contains("Acme"), "the token's org becomes the active one: {config}");
}

// ---------------------------------------------------------------- exit codes

#[tokio::test]
async fn without_a_session_commands_exit_3_with_a_hint() {
    let env = Env::new().await;
    let run = env.run_with(&["project", "list"], &[], None).await;
    assert_eq!(run.code, 3);
    let e = run.error();
    assert_eq!(e["kind"], "unauthenticated");
    assert!(e["hint"].as_str().unwrap().contains("fdt login"));
}

#[tokio::test]
async fn api_errors_map_to_exit_codes_and_keep_the_scope() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(err(403, "organizations.access.permission_required"))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/members")))
        .respond_with(err(404, "access.organization.not_found"))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}")))
        .respond_with(err(401, "auth.invalid_token"))
        .mount(&env.server)
        .await;

    let forbidden = env.run(&["org", "usage"]).await;
    assert_eq!(forbidden.code, 4);
    assert_eq!(forbidden.error()["scope"], "organizations.access.permission_required");
    let missing = env.run(&["org", "members"]).await;
    assert_eq!(missing.code, 5);
    let unauth = env.run(&["org", "show"]).await;
    assert_eq!(unauth.code, 3);
    assert!(!unauth.all().contains("S3cr3t"), "the token never appears in errors");
}

#[tokio::test]
async fn plan_quota_exits_6_with_the_fix() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "tienda-api", "slug": "tienda-api",
            "repository": {"full_name": "acme/tienda-api"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/configure")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"success": false, "status_code": 403,
            "error": {"code": 403, "message": "Deploy service limit reached", "scope": "quota.deploy.services",
                "meta": {"limit_key": "max_deploy_services", "limit": 1, "used": 1}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "create", "tienda-api", "--repo", "acme/tienda-api", "--size", "512"]).await;
    assert_eq!(run.code, 6, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["kind"], "quota");
    assert_eq!(e["scope"], "quota.deploy.services");
    let hint = e["hint"].as_str().unwrap();
    assert!(hint.contains("compra un extra") && hint.contains("sube de plan"), "{hint}");
    assert_eq!(e["details"]["meta"]["limit"], 1);
    let req = env.server.received_requests().await.unwrap().into_iter().find(|r| r.method.as_str() == "POST").unwrap();
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(body["memory_mb"], 512);
    assert_eq!(body["subdomain"], "tienda-api");
    assert!(body.get("slug").is_none(), "configure refuses slug (deploy.slug_not_allowed)");
}

#[tokio::test]
async fn usage_errors_exit_2_as_json() {
    let env = Env::new().await;
    let run = env.run(&["--json", "deploy", "--timeout", "nope"]).await;
    assert_eq!(run.code, 2);
    assert_eq!(run.error()["kind"], "usage");
}

// ---------------------------------------------------------------- resolution

#[tokio::test]
async fn names_slugs_and_ids_resolve_and_ambiguity_lists_candidates() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([
            {"id": SVC, "slug": "api", "name": "Tienda API"},
            {"id": "99999999-9999", "slug": "api-staging", "name": "Tienda API"},
        ])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}")))
        .respond_with(ok(json!({"id": SVC, "slug": "api", "name": "Tienda API"})))
        .mount(&env.server)
        .await;
    for query in ["api", SVC, "API"] {
        let run = env.run(&["service", "show", query]).await;
        assert_eq!(run.code, 0, "{query}: {}", run.stderr);
        assert_eq!(run.json()["id"], SVC);
    }
    let ambiguous = env.run(&["service", "show", "tienda api"]).await;
    assert_eq!(ambiguous.code, 2);
    let e = ambiguous.error();
    assert_eq!(e["kind"], "ambiguous");
    assert_eq!(e["details"]["candidates"].as_array().unwrap().len(), 2);
    let missing = env.run(&["service", "show", "nope"]).await;
    assert_eq!(missing.code, 5);
    assert_eq!(missing.error()["hint"], "fdt service list");
}

#[tokio::test]
async fn several_orgs_without_a_choice_fail_without_asking() {
    let env = Env::new().await;
    Mock::given(method("GET"))
        .and(path("/users/me/has-organization"))
        .respond_with(ok(json!({"organizations": [{"id": "a", "name": "Uno"}, {"id": "b", "name": "Dos"}]})))
        .mount(&env.server)
        .await;
    let run = env.run(&["project", "list"]).await;
    assert_eq!(run.code, 2);
    assert_eq!(run.error()["kind"], "missing_input");
    let run = env.run(&["use"]).await;
    assert_eq!(run.code, 2);

    // `fdt use` then remembers it.
    let run = env.run(&["use", "dos"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    Mock::given(method("GET"))
        .and(path("/organizations/b/projects"))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda", "services": []}])))
        .mount(&env.server)
        .await;
    let run = env.run(&["project", "list", "--json"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()[0]["name"], "Tienda");
}

#[tokio::test]
async fn link_writes_fdt_toml_and_commands_use_it() {
    let env = Env::new().await.with_org().await.with_service().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .and(query_param("size", "100"))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}")))
        .respond_with(ok(json!({"id": ORG, "name": "Acme"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/apps")))
        .respond_with(ok(json!([{"id": "app1"}])))
        .mount(&env.server)
        .await;
    let run = env.run(&["link", "--project", "tienda", "--service", "api"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let raw = std::fs::read_to_string(env.cwd.path().join(".fdt.toml")).unwrap();
    assert!(raw.contains(PROJECT) && raw.contains(SVC) && raw.contains(ORG), "{raw}");

    let sub = env.cwd.path().join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    let ctx = env.run_in(&sub, &["context"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(ctx.code, 0);
    let c = ctx.json();
    assert_eq!(c["project"], "Tienda");
    assert_eq!(c["service"], "api");
    assert_eq!(c["org_source"], ".fdt.toml");
    assert_eq!(c["token"]["source"], "env");

    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/logs")))
        .and(query_param("tail", "200"))
        .respond_with(ok(json!({"lines": [
            {"at": "2000-01-01T00:00:00Z", "stream": "stdout", "text": "viejo"},
            {"at": chrono_now(), "stream": "stdout", "text": "nuevo"},
        ]})))
        .mount(&env.server)
        .await;
    let logs = env.run_in(&sub, &["logs", "--since", "10m"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(logs.code, 0, "{}", logs.stderr);
    let lines = logs.json()["lines"].as_array().unwrap().clone();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["text"], "nuevo");

    let un = env.run(&["unlink"]).await;
    assert_eq!(un.code, 0);
    assert!(!env.cwd.path().join(".fdt.toml").exists());
}

fn chrono_now() -> String {
    // RFC 3339 "now" without pulling chrono into the test: the system clock in UTC.
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let days = secs / 86400;
    let rem = secs % 86400;
    let (y, m, d) = civil(days as i64);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

// ---------------------------------------------------------------- env

#[tokio::test]
async fn env_set_reads_merges_and_writes_the_whole_set_keeping_secrets() {
    let env = Env::new().await.with_org().await.with_service().await;
    let env_path = format!("/organizations/{ORG}/deploy/services/{SVC}/env");
    Mock::given(method("GET"))
        .and(path(env_path.as_str()))
        .respond_with(ok(json!([
            {"key": "MODE", "value": "dev", "is_secret": false},
            {"key": "STRIPE_KEY", "is_secret": true},
        ])))
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(env_path.as_str()))
        .and(body_json(json!({"vars": [
            {"key": "MODE", "value": "prod", "is_secret": false},
            {"key": "NEW", "value": "1", "is_secret": false},
            {"key": "STRIPE_KEY", "is_secret": true},
        ]})))
        .respond_with(ok(json!({"vars": [
            {"key": "MODE", "value": "prod", "is_secret": false},
            {"key": "NEW", "value": "1", "is_secret": false},
            {"key": "STRIPE_KEY", "is_secret": true},
        ], "deployment": {"id": "dep-env", "status": "queued"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["env", "set", "MODE=prod", "NEW=1", "--service", "api"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["diff"]["added"], json!(["NEW"]));
    assert_eq!(out["diff"]["changed"], json!(["MODE"]));
    assert_eq!(out["deployment"]["id"], "dep-env");

    // Nothing to change → no PUT (the mock above expects exactly one).
    let again = env.run(&["env", "set", "MODE=dev", "--service", "api", "--dry-run"]).await;
    assert_eq!(again.code, 0);
    assert_eq!(again.json()["dry_run"], true);
    let unset = env.run(&["env", "unset", "MISSING", "--service", "api"]).await;
    assert_eq!(unset.code, 0, "{}", unset.stderr);
    assert_eq!(unset.json()["changed"], false);
}

#[tokio::test]
async fn env_set_from_db_never_prints_the_url() {
    let env = Env::new().await.with_org().await.with_service().await;
    let env_path = format!("/organizations/{ORG}/deploy/services/{SVC}/env");
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [{"id": DB, "name": "tienda-pg", "engine": "postgres", "status": "ready"}]})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}/credentials")))
        .respond_with(ok(json!({"username": "u", "password": "Pa55word!",
            "internal_connection_string": "postgres://u:Pa55word!@db-1:5432/app?sslmode=disable"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(env_path.as_str()))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(env_path.as_str()))
        .and(body_json(json!({"vars": [{"key": "DATABASE_URL",
            "value": "postgres://u:Pa55word!@db-1:5432/app?sslmode=disable", "is_secret": true}]})))
        .respond_with(ok(json!({"vars": [{"key": "DATABASE_URL", "is_secret": true}], "deployment": null})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["env", "set", "DATABASE_URL", "--from-db", "tienda-pg", "--service", "api"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(!run.all().contains("Pa55word"), "the password never reaches the output: {}", run.all());

    let dry = env.run(&["env", "set", "DATABASE_URL", "--from-db", "tienda-pg", "--service", "api", "--dry-run"]).await;
    assert_eq!(dry.code, 0);
    assert!(!dry.all().contains("Pa55word"), "nor a dry run: {}", dry.all());

    // `db url` only prints it with --reveal.
    let refused = env.run(&["db", "url", "tienda-pg"]).await;
    assert_eq!(refused.code, 2);
    assert!(refused.error()["message"].as_str().unwrap().contains("--reveal"));
    assert!(!refused.all().contains("Pa55word"));
    let url = env.run(&["db", "url", "tienda-pg", "--reveal"]).await;
    assert_eq!(url.code, 0);
    assert!(url.stdout.contains("Pa55word"));
    // `db credentials` masks without --reveal.
    let masked = env.run(&["db", "credentials", "tienda-pg"]).await;
    assert_eq!(masked.code, 0, "{}", masked.stderr);
    assert!(!masked.all().contains("Pa55word"), "{}", masked.stdout);
    assert_eq!(masked.json()["revealed"], false);
    let shown = env.run(&["db", "credentials", "tienda-pg", "--reveal"]).await;
    assert_eq!(shown.json()["password"], "Pa55word!");
}

#[tokio::test]
async fn env_import_marks_secret_keys_and_list_masks_them() {
    let env = Env::new().await.with_org().await.with_service().await;
    let env_path = format!("/organizations/{ORG}/deploy/services/{SVC}/env");
    Mock::given(method("GET"))
        .and(path(env_path.as_str()))
        .respond_with(ok(json!([{"key": "OLD", "value": "x", "is_secret": false}])))
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(env_path.as_str()))
        .and(body_json(json!({"vars": [
            {"key": "A", "value": "1", "is_secret": false},
            {"key": "TOKEN", "value": "t0k", "is_secret": true},
        ]})))
        .respond_with(ok(json!({"vars": [{"key": "A", "value": "1", "is_secret": false},
            {"key": "TOKEN", "value": "t0k", "is_secret": true}], "deployment": null})))
        .expect(1)
        .mount(&env.server)
        .await;
    std::fs::write(env.cwd.path().join(".env"), "A=1\nTOKEN=t0k\n").unwrap();
    let run = env.run(&["env", "import", ".env", "--secret-key", "TOKEN", "--replace", "--service", "api"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["diff"]["removed"], json!(["OLD"]));
    assert!(!run.stdout.contains("t0k"), "secrets are masked in the output");
}

// ---------------------------------------------------------------- destructive

#[tokio::test]
async fn delete_needs_the_exact_name_and_dry_run_sends_nothing() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.server)
        .await;

    let none = env.run(&["project", "delete", "tienda"]).await;
    assert_eq!(none.code, 2);
    assert_eq!(none.error()["kind"], "confirmation_required");
    assert_eq!(none.error()["hint"], "--confirm Tienda");
    let wrong = env.run(&["project", "delete", "tienda", "--confirm", "tienda"]).await;
    assert_eq!(wrong.code, 2, "the name must match exactly");
    let dry_unconfirmed = env.run(&["project", "delete", "tienda", "--dry-run"]).await;
    assert_eq!(dry_unconfirmed.code, 2, "a dry run needs --confirm too");
    let dry = env.run(&["project", "delete", "tienda", "--dry-run", "--confirm", "Tienda"]).await;
    assert_eq!(dry.code, 0);
    let plan = dry.json();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["method"], "DELETE");
    let done = env.run(&["project", "delete", "tienda", "--confirm", "Tienda"]).await;
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert_eq!(done.json()["deleted"], PROJECT);
}

#[tokio::test]
async fn create_if_not_exists_returns_the_existing_one() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data": {"id": "new", "name": "Blog"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let existing = env.run(&["project", "create", "tienda", "--if-not-exists"]).await;
    assert_eq!(existing.code, 0, "{}", existing.stderr);
    assert_eq!(existing.json()["id"], PROJECT);
    let created = env.run(&["project", "create", "Blog", "--if-not-exists"]).await;
    assert_eq!(created.code, 0);
    assert_eq!(created.json()["id"], "new");
}

// ---------------------------------------------------------------- deploy

#[tokio::test]
async fn deploy_wait_follows_the_deployment_until_live() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "status_code": 202,
            "data": {"dispatched": false, "reason": "image_up_to_date", "deployment": {"id": "dep1", "status": "queued"}}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep1")))
        .respond_with(ok(json!({"deployment": {"id": "dep1", "status": "deploying", "phase": "pulling"}})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep1")))
        .respond_with(ok(json!({"deployment": {"id": "dep1", "status": "live", "phase": "live"}})))
        .with_priority(2)
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "api", "--wait", "--json"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["deployment"]["status"], "live");
}

#[tokio::test]
async fn deploy_wait_exits_7_when_the_deploy_fails_and_waits_for_the_build() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    // Before the dispatch there is one old deployment; the build then adds dep2.
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "old"}])))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "dep2"}, {"id": "old"}])))
        .with_priority(2)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": true, "reason": "new_commits", "deployment": null}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep2")))
        .respond_with(ok(json!({"deployment": {"id": "dep2", "status": "failed", "phase": "health_check",
            "error_code": "health_check_failed", "error_message": "no responde en /health"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "api", "--wait"]).await;
    assert_eq!(run.code, 7, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["kind"], "deploy_failed");
    assert!(e["hint"].as_str().unwrap().contains("fdt service diagnose api"));
}

#[tokio::test]
async fn deploy_dry_run_sends_nothing() {
    let env = Env::new().await.with_org().await.with_service().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "api", "--dry-run"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["path"], format!("/organizations/{ORG}/deploy/services/{SVC}/deploy"));
}

// ---------------------------------------------------------------- misc

#[tokio::test]
async fn raw_api_fills_the_context_and_keeps_the_status() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(json!({"projects": 1})))
        .mount(&env.server)
        .await;
    let run = env.run(&["api", "GET", "/organizations/{org}/usage"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["data"]["projects"], 1);
    let missing = env.run(&["api", "GET", "/nope"]).await;
    assert_eq!(missing.code, 5);
}

#[tokio::test]
async fn token_create_resolves_projects_and_prints_the_token_once() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/users/me/cli-tokens"))
        .and(body_json(json!({"name": "ci", "organization_id": ORG, "project_ids": [PROJECT],
            "level": "deploy", "expires_in_days": 30})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true,
            "data": {"id": "t2", "token": "fdt_t2_new", "kind": "scoped"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    // Without --reveal or --output it refuses before creating anything.
    let refused = env.run(&["token", "create", "ci", "-p", "tienda"]).await;
    assert_eq!(refused.code, 2);
    let file = env.cwd.path().join("tok");
    let run = env.run(&["token", "create", "ci", "-p", "tienda", "--output", file.to_str().unwrap()]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(!run.all().contains("fdt_t2_new"), "with --output the token is not printed");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "fdt_t2_new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn skills_install_into_the_repo() {
    let env = Env::new().await;
    std::fs::create_dir_all(env.cwd.path().join(".git")).unwrap();
    let list = env.run(&["skills"]).await;
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert!(list.json()["skills"].as_array().unwrap().iter().any(|s| s["name"] == "fdt-basics"));
    let add = env.run(&["skills", "add", "fdt-basics"]).await;
    assert_eq!(add.code, 0, "{}", add.stderr);
    assert!(env.cwd.path().join(".claude/skills/fdt-basics/SKILL.md").is_file());
    assert!(env.cwd.path().join(".agents/skills/fdt-basics/SKILL.md").is_file());
    let remove = env.run(&["skills", "remove", "fdt-basics", "--agent", "claude"]).await;
    assert_eq!(remove.code, 0);
    assert!(!env.cwd.path().join(".claude/skills/fdt-basics").exists());
}

#[tokio::test]
async fn logout_revokes_and_forgets_the_saved_token() {
    let env = Env::new().await;
    Mock::given(method("GET"))
        .and(path("/cli/whoami"))
        .respond_with(ok(json!({"user": {"email": "ana@acme.dev"}, "token": {"id": "t1", "kind": "session"}})))
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/cli/session"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.server)
        .await;
    let login = env.run_with(&["login", "--token", TOKEN], &[], None).await;
    assert_eq!(login.code, 0, "{}", login.stderr);
    let out = env.run_with(&["logout"], &[], None).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.json()["revoked"], true);
    let after = env.run_with(&["whoami"], &[], None).await;
    assert_eq!(after.code, 3);
}

// ---------------------------------------------------------------- second pass

/// A service that already has an image (so env changes restart it).
async fn with_live_service(env: Env) -> Env {
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "api", "name": "API", "status": "live", "branch": "main",
            "current_deployment_id": "dep0", "latest_deployment": {"id": "dep0", "status": "live"}}])))
        .mount(&env.server)
        .await;
    env
}

#[tokio::test]
async fn project_rename_patches_the_org_route() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}")))
        .and(body_json(json!({"name": "Tienda 2", "description": "nueva"})))
        .respond_with(ok(json!({"id": PROJECT, "name": "Tienda 2"})))
        .expect(1)
        .mount(&env.server)
        .await;
    let none = env.run(&["project", "rename", "tienda"]).await;
    assert_eq!(none.code, 2);
    let run = env.run(&["project", "rename", "tienda", "Tienda 2", "--description", "nueva"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["name"], "Tienda 2");
}

#[tokio::test]
async fn rollback_to_a_deployment_uses_its_digest_and_waits() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    let digest = format!("sha256:{}", "a".repeat(64));
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "3f2a9c1d-0000", "status": "superseded", "image_digest": digest},
            {"id": "bad00000-0000", "status": "failed", "error_code": "crashed", "image_digest": digest}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/rollback")))
        .and(body_json(json!({"image_digest": digest})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"id": "rb1", "status": "queued", "source": "rollback"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/rb1")))
        .respond_with(ok(json!({"deployment": {"id": "rb1", "status": "live"}})))
        .mount(&env.server)
        .await;
    let missing = env.run(&["rollback", "api"]).await;
    assert_eq!(missing.code, 2);
    let dry = env.run(&["rollback", "api", "--tag", "v1.2.0", "--dry-run"]).await;
    assert_eq!(dry.json()["body"]["image_tag"], "v1.2.0");
    let run = env.run(&["rollback", "api", "--to", "3f2a9c1d", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "live");
    // A deployment that never served is not a point to go back to (Core would accept it).
    let failed = env.run(&["rollback", "api", "--to", "bad0", "--dry-run"]).await;
    assert_eq!(failed.code, 2, "{}", failed.stderr);
    let e = failed.error();
    assert!(e["message"].as_str().unwrap().contains("terminó en failed, crashed"), "{e}");
    assert!(e["message"].as_str().unwrap().contains("--digest sha256:"), "{e}");
    assert_eq!(e["details"]["deployment"]["status"], "failed");
}

#[tokio::test]
async fn service_restart_pause_and_resume() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("POST"))
        .and(path(format!("{base}/restart")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": SVC, "status": "live"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/pause")))
        .respond_with(ok(json!({"id": SVC, "status": "paused"})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/resume")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": "res1", "status": "queued", "source": "resume"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/res1")))
        .respond_with(ok(json!({"deployment": {"id": "res1", "status": "live"}})))
        .mount(&env.server)
        .await;
    assert_eq!(env.run(&["service", "restart", "api"]).await.code, 0);
    let unconfirmed = env.run(&["service", "pause", "api"]).await;
    assert_eq!(unconfirmed.code, 2);
    assert_eq!(unconfirmed.error()["kind"], "confirmation_required");
    // A dry run asks for --confirm too: it would pass where the real one is refused.
    let dry_unconfirmed = env.run(&["service", "pause", "api", "--dry-run"]).await;
    assert_eq!(dry_unconfirmed.code, 2);
    assert_eq!(dry_unconfirmed.error()["scope"], "fdt.confirmation_required");
    let dry = env.run(&["service", "pause", "-s", "api", "--confirm", "api", "--dry-run"]).await;
    assert_eq!(dry.json()["path"], format!("{base}/pause"));
    let paused = env.run(&["service", "pause", "api", "--confirm", "api"]).await;
    assert_eq!(paused.code, 0, "{}", paused.stderr);
    let resumed = env.run(&["service", "resume", "api", "--wait"]).await;
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.json()["status"], "live");
}

#[tokio::test]
async fn logs_send_since_and_until_to_core() {
    let env = Env::new().await.with_org().await.with_service().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/logs")))
        .and(query_param("since", "2026-11-23T10:00:00Z"))
        .and(query_param("until", "2026-11-23T11:00:00Z"))
        .respond_with(ok(json!({"lines": [{"at": "2026-11-23T10:30:00Z", "stream": "stdout", "text": "hola"}]})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["logs", "api", "--since", "2026-11-23T10:00:00Z", "--until", "2026-11-23T11:00:00Z"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["lines"][0]["text"], "hola");
    let bad = env.run(&["logs", "api", "--since", "2026-11-23T11:00:00Z", "--until", "2026-11-23T10:00:00Z"]).await;
    assert_eq!(bad.code, 2);
}

#[tokio::test]
async fn deploy_rebuild_sends_the_body_and_dry_run_predicts() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("POST"))
        .and(path(format!("{base}/deploy")))
        .and(body_json(json!({"rebuild": true})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": true, "reason": "rebuild", "deployment": null}})))
        .expect(1)
        .mount(&env.server)
        .await;
    // The mocked service has no image: Core would run the workflow (no_image).
    let dry = env.run(&["deploy", "api", "--dry-run"]).await;
    assert_eq!(dry.json()["prediction"]["would"], "workflow");
    assert_eq!(dry.json()["prediction"]["reason"], "no_image");
    let run = env.run(&["deploy", "api", "--rebuild"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["reason"], "rebuild");
}

#[tokio::test]
async fn deploy_dry_run_on_a_live_service_says_it_cannot_tell() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let dry = env.run(&["deploy", "api", "--dry-run"]).await;
    let p = dry.json()["prediction"].clone();
    assert_eq!(p["would"], "redeploy_or_workflow");
    assert_eq!(p["certain"], false);
}

#[tokio::test]
async fn wait_timeout_exits_8() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("POST"))
        .and(path(format!("{base}/redeploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": "dep9", "status": "queued"}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep9")))
        .respond_with(ok(json!({"deployment": {"id": "dep9", "status": "deploying"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["redeploy", "api", "--wait", "--timeout", "1s"]).await;
    assert_eq!(run.code, 8, "{}", run.stderr);
    assert_eq!(run.error()["kind"], "timeout");
}

#[tokio::test]
async fn parallel_deploys_are_flagged_as_ambiguous() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([])))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "mine"}, {"id": "theirs"}])))
        .with_priority(2)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": true, "reason": "new_commits", "deployment": null}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/mine")))
        .respond_with(ok(json!({"deployment": {"id": "mine", "status": "live"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "api", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["ambiguous"], true);
    assert_eq!(out["candidates"].as_array().unwrap().len(), 2);
    assert!(run.stderr.contains("en paralelo"));
}

#[tokio::test]
async fn cli_token_scopes_exit_4_with_what_is_needed() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("POST"))
        .and(path(format!("{base}/restart")))
        .respond_with(err(403, "cli.token_level"))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "repository": {"full_name": "acme/api"}},
            {"id": "app2", "repository": {"full_name": "acme/web"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app2/deploy/configure")))
        .respond_with(err(403, "cli.token_scope"))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/members")))
        .respond_with(err(403, "cli.token_scope"))
        .mount(&env.server)
        .await;
    let level = env.run(&["service", "restart", "api"]).await;
    assert_eq!(level.code, 4);
    assert_eq!(level.error()["scope"], "cli.token_level");
    assert!(level.error()["hint"].as_str().unwrap().contains("--level admin"));
    let scoped = env.run(&["service", "create", "web", "--repo", "acme/web"]).await;
    assert_eq!(scoped.code, 4);
    let message = scoped.error()["message"].as_str().unwrap().to_owned();
    assert!(message.contains("crear servicios") && message.contains("project_ids"), "{message}");
    let members = env.run(&["org", "members"]).await;
    assert_eq!(members.code, 4);
    assert!(members.error()["message"].as_str().unwrap().contains("ver los miembros"));
}

#[tokio::test]
async fn login_when_core_is_not_configured_explains_it() {
    let env = Env::new().await;
    Mock::given(method("POST"))
        .and(path("/cli/device/code"))
        .respond_with(err(503, "cli.not_configured"))
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login"], &[], None).await;
    assert_eq!(run.code, 1);
    assert_eq!(run.error()["scope"], "cli.not_configured");
    assert!(run.error()["hint"].as_str().unwrap().contains("--with-token"));
}

#[tokio::test]
async fn slow_down_uses_the_interval_core_sends() {
    let env = Env::new().await;
    mount_device_code(&env.server).await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"success": false,
            "error": {"code": 400, "message": "slow down", "scope": "cli.slow_down", "meta": {"interval": 7}}})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ok(json!({"token": TOKEN, "token_id": "t", "kind": "session", "expires_at": "2027-01-01T00:00:00Z",
            "user": {"id": "u", "email": "a@b.c", "name": "A"}})))
        .with_priority(2)
        .mount(&env.server)
        .await;
    let started = std::time::Instant::now();
    let run = env.run_with(&["login"], &[], None).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    // 1 unit before the first poll + 7 after slow_down, 5 ms each.
    assert!(started.elapsed() >= std::time::Duration::from_millis(40));
}

#[tokio::test]
async fn env_secrets_from_env_and_argv_warning_and_redeploy_flag() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let env_path = format!("/organizations/{ORG}/deploy/services/{SVC}/env");
    Mock::given(method("GET"))
        .and(path(env_path.as_str()))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(env_path.as_str()))
        .and(body_json(json!({"vars": [{"key": "STRIPE_KEY", "value": "sk_from_env", "is_secret": true}]})))
        .respond_with(ok(json!({"vars": [{"key": "STRIPE_KEY", "is_secret": true}],
            "deployment": {"id": "envdep", "status": "queued"}, "deployment_skipped_reason": null})))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["env", "set", "A=1", "--service", "api", "--dry-run"]).await;
    assert_eq!(dry.code, 0);
    assert_eq!(dry.json()["redeploys"], true);
    let argv = env.run(&["env", "set", "TOK=abc", "--secret", "--service", "api", "--dry-run"]).await;
    assert!(argv.stderr.contains("historial"), "{}", argv.stderr);
    assert!(!argv.stdout.contains("abc"));
    let run = env
        .run_with(
            &["env", "set", "STRIPE_KEY", "--secret", "--from-env", "MY_STRIPE", "--service", "api"],
            &[("FDT_TOKEN", TOKEN), ("MY_STRIPE", "sk_from_env")],
            None,
        )
        .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(!run.stderr.contains("historial"));
    assert!(!run.all().contains("sk_from_env"));
    assert_eq!(run.json()["redeploys"], true);
    assert_eq!(run.json()["deployment"]["id"], "envdep");
    let missing = env.run(&["env", "set", "K", "--from-env", "NOT_SET_ANYWHERE", "--service", "api"]).await;
    assert_eq!(missing.code, 2);
}

#[tokio::test]
async fn service_setup_is_read_only_and_rotation_needs_confirm() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/setup")))
        .respond_with(ok(json!({"workflow_yaml": "name: x\n", "workflow_path": ".github/workflows/foundathyon.yml",
            "secret_name": "FOUNDATHYON_REGISTRY_TOKEN", "registry_token": null})))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/registry-token")))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true,
            "data": {"id": "r1", "secret": "fdr_r1_SECRETVALUE", "username": "acme"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/workflow")))
        .and(body_json(json!({"workflow_mode": "commit"})))
        .respond_with(ok(json!({"service": {}, "workflow": {"mode": "commit", "status": "installed", "error": null}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let setup = env.run(&["service", "setup", "api", "--write-workflow"]).await;
    assert_eq!(setup.code, 0, "{}", setup.stderr);
    assert!(env.cwd.path().join(".github/workflows/foundathyon.yml").is_file());
    let install = env.run(&["service", "install-workflow", "api", "--mode", "commit"]).await;
    assert_eq!(install.code, 0, "{}", install.stderr);
    assert!(install.stderr.contains("git pull"), "{}", install.stderr);
    let unconfirmed = env.run(&["service", "rotate-registry-token", "api", "--reveal"]).await;
    assert_eq!(unconfirmed.code, 2);
    let no_dest = env.run(&["service", "rotate-registry-token", "api", "--confirm", "api"]).await;
    assert_eq!(no_dest.code, 2);
    let file = env.cwd.path().join("fdr");
    let rotated = env
        .run(&["service", "rotate-registry-token", "api", "--confirm", "api", "--output", file.to_str().unwrap()])
        .await;
    assert_eq!(rotated.code, 0, "{}", rotated.stderr);
    assert!(!rotated.all().contains("SECRETVALUE"));
    assert!(std::fs::read_to_string(&file).unwrap().contains("fdr_r1_SECRETVALUE"));
}

#[tokio::test]
async fn link_checks_that_the_org_exists_before_writing() {
    let env = Env::new().await;
    Mock::given(method("GET"))
        .and(path("/organizations/gone"))
        .respond_with(err(404, "access.organization.not_found"))
        .mount(&env.server)
        .await;
    std::fs::write(env.cwd.path().join(".fdt.toml"), "org = \"gone\"\norg_name = \"Vieja\"\n").unwrap();
    let sub = env.cwd.path().join("app");
    std::fs::create_dir_all(sub.join(".git")).unwrap();
    let run = env.run_in(&sub, &["link"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(run.code, 5, "{}", run.stderr);
    assert!(!sub.join(".fdt.toml").exists());
}

#[tokio::test]
async fn scoped_lists_say_they_are_filtered() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": [],
            "meta": {"limits": {}, "cli_filtered": true}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "list"]).await;
    assert_eq!(run.code, 0);
    assert!(run.stderr.contains("filtrada"), "{}", run.stderr);
}

// ------------------------------------------- found against a real Core + Postgres

#[tokio::test]
async fn db_credentials_without_reveal_does_not_fetch_the_password() {
    // A read token gets 403 cli.token_level on …/credentials: without --reveal
    // fdt shows what the base itself carries and never asks for the secret.
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [{"id": DB, "name": "tienda-pg", "username": "u", "db_name": "app",
            "port": 5432, "internal_host": "db-1", "internal_connection_string": "postgres://u@db-1:5432/app"}]})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}/credentials")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"success": false, "error": {"code": 403,
            "scope": "cli.token_level", "message": "This read returns a secret and needs a token of level deploy or higher"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let masked = env.run(&["db", "credentials", "tienda-pg"]).await;
    assert_eq!(masked.code, 0, "{}", masked.stderr);
    let out = masked.json();
    assert_eq!(out["revealed"], false);
    assert_eq!(out["username"], "u");
    assert_eq!(out["internal_connection_string"], "postgres://u@db-1:5432/app");
    // --reveal does ask (the one call the mock expects) and says which level it needs.
    let shown = env.run(&["db", "credentials", "tienda-pg", "--reveal"]).await;
    assert_eq!(shown.code, 4);
    assert!(shown.error()["hint"].as_str().unwrap().contains("--level deploy"), "{}", shown.stderr);
}

#[tokio::test]
async fn token_revoke_reports_the_cascade_and_takes_an_id_without_listing() {
    let env = Env::new().await;
    let id = "55555555-5555-4555-8555-555555555555";
    Mock::given(method("DELETE"))
        .and(path(format!("/users/me/cli-tokens/{id}")))
        .respond_with(ok(json!({"id": id, "kind": "session", "cascade_revoked": 3})))
        .expect(1)
        .mount(&env.server)
        .await;
    // No GET /users/me/cli-tokens mock: a scoped token cannot list, but can revoke itself by id.
    let run = env.run(&["token", "revoke", id]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["cascade_revoked"], 3);
    assert!(run.stderr.contains("3 token(s)"), "{}", run.stderr);
}

#[tokio::test]
async fn another_org_id_goes_to_core_and_exits_4() {
    // A scoped token only lists its own org; an id it does not list is
    // Core's call (403 cli.token_scope), not "not found".
    let env = Env::new().await.with_org().await;
    let other = "66666666-6666-4666-8666-666666666666";
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{other}/projects")))
        .respond_with(err(403, "cli.token_scope"))
        .mount(&env.server)
        .await;
    let run = env.run(&["project", "list", "--org", other]).await;
    assert_eq!(run.code, 4, "{}", run.stderr);
    assert_eq!(run.error()["scope"], "cli.token_scope");
    // A name it does not list is still not found, with a hint about scoped tokens.
    let name = env.run(&["project", "list", "--org", "Beta"]).await;
    assert_eq!(name.code, 5);
    assert!(name.error()["hint"].as_str().unwrap().contains("scoped"));
}

#[tokio::test]
async fn service_create_dry_run_shows_the_body_it_sends_and_the_real_url() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "slug": "api", "repository": {"full_name": "acme/Deploy_Test.API"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": [],
            "meta": {"limits": {"service_memory_mb_options": [256]}}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/subdomain")))
        .respond_with(ok(json!({"suffix": "acme", "domain": "foundathyon.dev"})))
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "create", "web", "--repo", "acme/Deploy_Test.API", "--dry-run"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let plan = run.json();
    assert!(plan["body"].get("env").is_none(), "no env → no env field: {}", run.stdout);
    // The panel's route, the panel's defaults.
    assert_eq!(plan["path"], format!("/organizations/{ORG}/apps/app1/deploy/configure"));
    assert_eq!(plan["body"]["port"], 3000);
    assert_eq!(plan["body"]["memory_mb"], 256);
    assert_eq!(plan["body"]["subdomain"], "web");
    assert_eq!(plan["body"]["workflow_mode"], "commit");
    assert!(run.stderr.contains("git pull"), "{}", run.stderr);
    // configure puts the org suffix after the chosen part: that is the real URL.
    assert_eq!(plan["url"], "https://web-acme.foundathyon.dev");
    assert_eq!(plan["url_certain"], true);
    assert_eq!(plan["service_memory_mb_options"], json!([256]));
    assert!(run.stderr.contains("https://web-acme.foundathyon.dev") && run.stderr.contains("256"), "{}", run.stderr);

    // Without a subdomain Core draws it: the dry run does not promise one.
    let drawn = env.run(&["service", "create", "--repo", "acme/Deploy_Test.API", "--dry-run"]).await;
    assert_eq!(drawn.code, 0, "{}", drawn.stderr);
    assert_eq!(drawn.json()["url_certain"], false);
    assert_eq!(drawn.json()["url"], "https://deploy-test-api-xxxxxxxx.foundathyon.dev");

    // More memory than the plan allows: refused before sending, also in a dry run.
    let big = env.run(&["service", "create", "web", "--repo", "acme/Deploy_Test.API", "--memory", "512", "--dry-run"]).await;
    assert_eq!(big.code, 6, "{}", big.stderr);
    assert_eq!(big.error()["scope"], "quota.deploy.service_memory");
}

#[tokio::test]
async fn service_create_refuses_invalid_subdomains_locally() {
    let env = Env::new().await;
    // No mocks: nothing may reach the API.
    for name in ["Bad_Name", "tienda.web", "web-"] {
        let run = env.run(&["service", "create", name, "--repo", "acme/web"]).await;
        assert_eq!(run.code, 2, "{name}: {}", run.stderr);
        assert_eq!(run.error()["scope"], "deploy.subdomain_invalid");
    }
    assert!(env.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn service_create_if_not_exists_finds_the_app_service_whatever_its_suffix() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "deploy-test-api", "repository": {"full_name": "acme/deploy-test-api"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "deploy-test-api-wscmaiud", "name": "deploy-test-api",
            "app_id": "app1", "status": "live", "url": "https://deploy-test-api-wscmaiud.foundathyon.dev"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/configure")))
        .respond_with(err(500, "never"))
        .expect(0)
        .mount(&env.server)
        .await;
    let found = env.run(&["service", "create", "deploy-test-api", "--repo", "acme/deploy-test-api", "--if-not-exists"]).await;
    assert_eq!(found.code, 0, "{}", found.stderr);
    assert_eq!(found.json()["id"], SVC);
    assert_eq!(found.json()["created"], false);
    // Without --if-not-exists it does not let configure overwrite it.
    let refused = env.run(&["service", "create", "otro", "--repo", "acme/deploy-test-api"]).await;
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert_eq!(refused.error()["scope"], "fdt.service_exists");
}

#[tokio::test]
async fn service_create_goes_through_configure_like_the_panel() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "web", "repository": {"full_name": "acme/web"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/subdomain")))
        .respond_with(ok(json!({"suffix": "acme", "domain": "foundathyon.dev"})))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/configure")))
        .and(body_json(json!({"subdomain": "tienda-web", "port": 3000, "memory_mb": 256,
            "auto_deploy": false, "workflow_mode": "commit"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "status_code": 201, "data": {
            "service": {"id": SVC, "slug": "tienda-web-acme", "url": "https://tienda-web-acme.foundathyon.dev", "app_id": "app1"},
            "workflow": {"mode": "commit", "status": "committed", "commit_sha": "abcdef0123"}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "create", "tienda-web", "--repo", "acme/web", "--no-auto-deploy"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["slug"], "tienda-web-acme");
    assert_eq!(out["created"], true);
    assert_eq!(out["workflow"]["status"], "committed");
    assert!(run.stderr.contains("abcdef0") && run.stderr.contains("git pull"), "{}", run.stderr);
}

#[tokio::test]
async fn raw_api_errors_leave_stdout_empty_and_carry_the_body() {
    let env = Env::new().await;
    Mock::given(method("GET"))
        .and(path("/gone"))
        .respond_with(ResponseTemplate::new(404).set_body_string("404 page not found"))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/core-404"))
        .respond_with(err(404, "deploy.service_not_found"))
        .mount(&env.server)
        .await;
    let run = env.run(&["api", "GET", "/gone"]).await;
    assert_eq!(run.code, 5);
    assert!(run.stdout.is_empty(), "stdout: {}", run.stdout);
    let e = run.error();
    assert_eq!(e["details"]["body"], "404 page not found");
    assert!(e.get("scope").is_none());
    assert!(e["message"].as_str().unwrap().contains("gateway"), "{e}");
    let core = env.run(&["api", "GET", "/core-404"]).await;
    assert!(core.stdout.is_empty());
    assert_eq!(core.error()["scope"], "deploy.service_not_found");
    assert_eq!(core.error()["details"]["body"]["error"]["scope"], "deploy.service_not_found");
}

#[tokio::test]
async fn skills_remove_expands_all_validates_names_and_leaves_no_empty_dirs() {
    let env = Env::new().await;
    std::fs::create_dir_all(env.cwd.path().join(".git")).unwrap();
    assert_eq!(env.run(&["skills", "add", "all"]).await.code, 0);
    let unknown = env.run(&["skills", "remove", "no-such-skill"]).await;
    assert_eq!(unknown.code, 5, "{}", unknown.stderr);
    let all = env.run(&["skills", "remove", "all"]).await;
    assert_eq!(all.code, 0, "{}", all.stderr);
    assert!(all.json()["changed"].as_array().unwrap().len() >= 2);
    assert!(!env.cwd.path().join(".claude").exists(), "no empty .claude/skills left");
    assert!(!env.cwd.path().join(".agents").exists(), "no empty .agents/skills left");
    let again = env.run(&["skills", "remove", "fdt-basics"]).await;
    assert_eq!(again.code, 5, "not installed: {}", again.stderr);
}

#[tokio::test]
async fn project_create_if_not_exists_with_two_namesakes_is_ambiguous() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}, {"id": "p2", "name": "tienda"}])))
        .mount(&env.server)
        .await;
    let run = env.run(&["project", "create", "Tienda", "--if-not-exists"]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert_eq!(run.error()["kind"], "ambiguous");
    assert_eq!(run.error()["details"]["candidates"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn deploys_take_a_short_prefix_and_the_service_by_flag() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "3f2a9c1d-0000", "status": "live"}, {"id": "b7000000-0000", "status": "failed"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/3f2a9c1d-0000")))
        .respond_with(ok(json!({"deployment": {"id": "3f2a9c1d-0000", "status": "live"}})))
        .mount(&env.server)
        .await;
    let short = env.run(&["deploys", "api", "3f"]).await;
    assert_eq!(short.code, 0, "{}", short.stderr);
    assert_eq!(short.json()["deployment"]["id"], "3f2a9c1d-0000");
    let flag = env.run(&["deploys", "-s", "api", "3f2a"]).await;
    assert_eq!(flag.code, 0, "{}", flag.stderr);
    let job = env.run(&["deploys", "api", "--job", "1"]).await;
    assert_eq!(job.code, 2);
}

#[tokio::test]
async fn dry_runs_refuse_what_the_real_run_would() {
    let env = with_live_service(Env::new().await.with_org().await).await;
    let bad = env.run(&["rollback", "api", "--digest", "sha256:nope", "--dry-run"]).await;
    assert_eq!(bad.code, 2, "{}", bad.stderr);
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [], "engines": ["postgres"]})))
        .mount(&env.server)
        .await;
    let mongo = env.run(&["db", "create", "cache", "--engine", "mongo", "--dry-run"]).await;
    assert_eq!(mongo.code, 2, "{}", mongo.stderr);
    assert!(mongo.error()["message"].as_str().unwrap().contains("postgres"));
    let pg = env.run(&["db", "create", "cache", "--dry-run"]).await;
    assert_eq!(pg.code, 0, "{}", pg.stderr);
    let unconfirmed = env.run(&["service", "delete", "api", "--dry-run"]).await;
    assert_eq!(unconfirmed.code, 2);
    let rotate = env.run(&["service", "rotate-registry-token", "api", "--dry-run"]).await;
    assert_eq!(rotate.code, 2);
}

#[tokio::test]
async fn install_workflow_uses_the_service_mode_and_warns_when_it_differs() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "web", "app_id": "app1", "workflow_mode": "commit", "branch": "main"}])))
        .mount(&env.server)
        .await;
    let same = env.run(&["service", "install-workflow", "web", "--dry-run"]).await;
    assert_eq!(same.code, 0, "{}", same.stderr);
    assert_eq!(same.json()["body"]["workflow_mode"], "commit");
    let other = env.run(&["service", "install-workflow", "web", "--mode", "pull_request", "--dry-run"]).await;
    assert!(other.stderr.contains("workflow_mode commit"), "{}", other.stderr);
}

#[tokio::test]
async fn env_set_from_db_dry_run_does_not_read_the_password() {
    let env = Env::new().await.with_org().await.with_service().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [{"id": DB, "name": "tienda-pg"}]})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}/credentials")))
        .respond_with(err(403, "cli.token_level"))
        .expect(0)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/env")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    let dry = env.run(&["env", "set", "DATABASE_URL", "--from-db", "tienda-pg", "-s", "api", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["diff"]["added"], json!(["DATABASE_URL"]));
    // env list without variables says so; list and pull take the service as an argument too.
    let list = env.run(&["env", "list", "api"]).await;
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.json(), json!([]));
    assert!(list.stderr.contains("no tiene variables"), "{}", list.stderr);
    let unset = env.run(&["env", "unset", "NOPE", "-s", "api"]).await;
    assert!(unset.stderr.contains("NOPE no existe"), "{}", unset.stderr);
}

#[tokio::test]
async fn project_tokens_hear_that_a_missing_resource_may_be_out_of_scope() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": [],
            "meta": {"cli_filtered": true}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": [],
            "meta": {"cli_filtered": true}})))
        .mount(&env.server)
        .await;
    for args in [["service", "show", "otro"], ["project", "show", "otro"]] {
        let run = env.run(&args).await;
        assert_eq!(run.code, 5);
        assert!(run.error()["message"].as_str().unwrap().contains("fuera del alcance del token"), "{}", run.stderr);
    }
}

#[tokio::test]
async fn link_refuses_a_service_of_another_project() {
    let env = Env::new().await.with_org().await.with_service().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}")))
        .respond_with(ok(json!({"id": ORG, "name": "Acme"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/apps")))
        .respond_with(ok(json!([{"id": "other-app"}])))
        .mount(&env.server)
        .await;
    let run = env.run(&["link", "-p", "tienda", "-s", "api"]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert!(!env.cwd.path().join(".fdt.toml").exists());
}

#[tokio::test]
async fn revoking_the_current_session_needs_confirm() {
    let env = Env::new().await;
    let id = "55555555-5555-4555-8555-555555555555";
    Mock::given(method("GET"))
        .and(path("/cli/whoami"))
        .respond_with(ok(json!({"user": {"email": "ana@acme.dev"}, "token": {"id": id, "kind": "session", "name": "fdt en mac"}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users/me/cli-tokens"))
        .respond_with(ok(json!([{"id": id, "kind": "session", "name": "fdt en mac"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/users/me/cli-tokens/{id}")))
        .respond_with(ok(json!({"id": id, "cascade_revoked": 2})))
        .expect(1)
        .mount(&env.server)
        .await;
    let refused = env.run(&["token", "revoke", "fdt en mac"]).await;
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert_eq!(refused.error()["kind"], "confirmation_required");
    let dry = env.run(&["token", "revoke", id, "--dry-run"]).await;
    assert_eq!(dry.code, 2, "a dry run needs it too");
    let done = env.run(&["token", "revoke", id, "--confirm", "fdt en mac"]).await;
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert_eq!(done.json()["current"], true);
}

#[tokio::test]
async fn device_login_waits_out_rate_limits() {
    let env = Env::new().await;
    // /device/code: one 429 with Retry-After, then the code.
    Mock::given(method("POST"))
        .and(path("/cli/device/code"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "2").set_body_json(json!({
            "success": false, "error": {"code": 429, "message": "slow", "scope": "cli.rate_limited", "meta": {"retry_after": 2}}})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/code"))
        .respond_with(ok(json!({"device_code": "dev-123", "user_code": "ABCD-EFGH",
            "verification_uri": "https://app.foundathyon.com/cli", "expires_in": 600, "interval": 1})))
        .with_priority(2)
        .mount(&env.server)
        .await;
    // /device/token: two 429s (header and meta only), then approved.
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "3").set_body_string("too many"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({"success": false,
            "error": {"code": 429, "message": "slow", "scope": "cli.rate_limited", "meta": {"retry_after": 2}}})))
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/cli/device/token"))
        .respond_with(ok(json!({"token": TOKEN, "token_id": "tok1", "kind": "session",
            "user": {"id": "u1", "email": "ana@acme.dev"}})))
        .with_priority(3)
        .mount(&env.server)
        .await;
    let run = env.run_with(&["login", "--no-browser"], &[], None).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["user"]["email"], "ana@acme.dev");
    assert!(run.stderr.contains("429"), "says it is waiting for the limit: {}", run.stderr);
    let requests = env.server.received_requests().await.unwrap();
    assert_eq!(requests.iter().filter(|r| r.url.path() == "/cli/device/code").count(), 2);
    assert_eq!(requests.iter().filter(|r| r.url.path() == "/cli/device/token").count(), 3);
}

#[tokio::test]
async fn confirmation_at_end_of_input_cancels_with_exit_2() {
    // ui::ask_line returns None at EOF (unit test in ui.rs); here, the
    // non-interactive path: no terminal → exit 2 right away, never waiting.
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    let started = std::time::Instant::now();
    let run = env.run_with(&["project", "delete", "tienda"], &[("FDT_TOKEN", TOKEN)], Some("")).await;
    assert_eq!(run.code, 2);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[tokio::test]
async fn service_create_workflow_modes_in_dry_run() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "web", "repository": {"full_name": "acme/web"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/subdomain")))
        .respond_with(ok(json!({"suffix": "acme", "domain": "foundathyon.dev"})))
        .mount(&env.server)
        .await;
    let default = env.run(&["service", "create", "web", "--repo", "acme/web", "--dry-run"]).await;
    assert_eq!(default.json()["body"]["workflow_mode"], "commit");
    assert!(default.stderr.contains("git pull") && default.stderr.contains("primer build"), "{}", default.stderr);
    let pr = env.run(&["service", "create", "web", "--repo", "acme/web", "--workflow-mode", "pull_request", "--dry-run"]).await;
    assert_eq!(pr.json()["body"]["workflow_mode"], "pull_request");
    assert!(pr.stderr.contains("pull request"), "{}", pr.stderr);
    let manual = env.run(&["service", "create", "web", "--repo", "acme/web", "--workflow-mode", "manual", "--dry-run"]).await;
    assert_eq!(manual.json()["body"]["workflow_mode"], "manual");
}

#[tokio::test]
async fn install_workflow_defaults_to_commit_when_the_service_is_manual() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "web-acme", "app_id": "app1", "workflow_mode": "manual", "branch": "main"}])))
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "install-workflow", "web-acme", "--dry-run"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["body"]["workflow_mode"], "commit");
    assert!(run.stderr.contains("git pull"), "{}", run.stderr);
}

// ---------------------------------------------------------------- prod test findings

const DIGEST_LIVE: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const HEAD: &str = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";

fn check(id: &str, status: &str, code: &str, details: Value) -> Value {
    json!({"id": id, "status": status, "code": code, "details": details})
}

/// A live service whose current deployment runs DIGEST_LIVE, built from HEAD.
async fn live_with_history(env: &Env) {
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "api-acme", "name": "api", "status": "live", "branch": "main",
            "url": "https://api-acme.foundathyon.dev", "auto_deploy": true,
            "app": {"repository_full_name": "acme/api"},
            "current_deployment_id": "dep0", "latest_deployment": {"id": "dep0", "status": "live"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([{"id": "dep0", "status": "live", "source": "registry_push",
            "image_tag": HEAD, "image_digest": DIGEST_LIVE, "commit_sha": HEAD}])))
        .mount(&env.server)
        .await;
}

/// …/diagnostics: the first answer has the old run; the next ones, `run` and `image`.
async fn diagnostics_after_dispatch(env: &Env, run: Value, image: Value) {
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/diagnostics")))
        .respond_with(ok(json!({"summary": "ok", "checks": [
            check("workflow_run", "ok", "ok", json!({"run_url": "https://github.com/acme/api/actions/runs/1", "head_sha": HEAD, "conclusion": "success"})),
            check("image_pushed", "ok", "ok", json!({"tag": HEAD, "digest": DIGEST_LIVE})),
        ]})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/diagnostics")))
        .respond_with(ok(json!({"summary": "ok", "checks": [run, image]})))
        .with_priority(2)
        .mount(&env.server)
        .await;
}

async fn mount_rebuild(env: &Env) {
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deploy")))
        .and(body_json(json!({"rebuild": true})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": true, "reason": "rebuild", "deployment": null}})))
        .expect(1)
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn rebuild_wait_with_the_same_image_ends_ok_as_unchanged() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    mount_rebuild(&env).await;
    diagnostics_after_dispatch(
        &env,
        check("workflow_run", "ok", "ok", json!({"run_url": "https://github.com/acme/api/actions/runs/2", "head_sha": HEAD, "conclusion": "success"})),
        check("image_pushed", "ok", "ok", json!({"tag": HEAD, "digest": DIGEST_LIVE})),
    )
    .await;
    let run = env.run(&["deploy", "api", "--rebuild", "--wait", "--timeout", "30s"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["unchanged"], true);
    assert_eq!(out["unchanged_reason"], "same_image");
    assert_eq!(out["image_digest"], DIGEST_LIVE);
    assert_eq!(out["deployment"]["id"], "dep0");
    assert!(run.stderr.contains("Sin cambios"), "{}", run.stderr);
}

#[tokio::test]
async fn rebuild_wait_exits_7_when_the_build_fails() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    mount_rebuild(&env).await;
    diagnostics_after_dispatch(
        &env,
        check("workflow_run", "error", "failed", json!({"run_url": "https://github.com/acme/api/actions/runs/2", "head_sha": HEAD, "conclusion": "failure"})),
        check("image_pushed", "ok", "ok", json!({"tag": HEAD, "digest": DIGEST_LIVE})),
    )
    .await;
    let run = env.run(&["deploy", "api", "--rebuild", "--wait", "--timeout", "30s"]).await;
    assert_eq!(run.code, 7, "{}", run.stderr);
    let e = run.error();
    assert!(e["message"].as_str().unwrap().contains("actions/runs/2"), "{e}");
}

#[tokio::test]
async fn rebuild_wait_of_an_image_that_is_not_live_says_how_to_deploy_it() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    mount_rebuild(&env).await;
    let other = format!("sha256:{}", "2".repeat(64));
    diagnostics_after_dispatch(
        &env,
        check("workflow_run", "ok", "ok", json!({"run_url": "https://github.com/acme/api/actions/runs/2", "head_sha": "f".repeat(40), "conclusion": "success"})),
        check("image_pushed", "ok", "ok", json!({"tag": "f".repeat(40), "digest": other})),
    )
    .await;
    let run = env.run(&["deploy", "api", "--rebuild", "--wait", "--timeout", "30s"]).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    let e = run.error();
    assert!(e["hint"].as_str().unwrap().contains("fdt deploy api-acme --wait"), "{e}");
}

#[tokio::test]
async fn wait_for_an_image_times_out_saying_what_it_saw() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    mount_rebuild(&env).await;
    diagnostics_after_dispatch(
        &env,
        check("workflow_run", "pending", "in_progress", json!({"run_url": "https://github.com/acme/api/actions/runs/2"})),
        check("image_pushed", "ok", "ok", json!({})),
    )
    .await;
    let run = env.run(&["deploy", "api", "--rebuild", "--wait", "--timeout", "1s"]).await;
    assert_eq!(run.code, 8, "{}", run.stderr);
    let e = run.error();
    let message = e["message"].as_str().unwrap();
    assert!(message.contains("in_progress") && message.contains("fdt service diagnose api-acme"), "{message}");
}

#[tokio::test]
async fn deploy_failure_says_the_exact_commands_to_see_why() {
    let env = Env::new().await.with_org().await.with_service().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("POST"))
        .and(path(format!("{base}/redeploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": "dep7abcdef", "status": "queued"}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep7abcdef")))
        .respond_with(ok(json!({"deployment": {"id": "dep7abcdef", "status": "failed", "phase": "starting",
            "error_code": "out_of_memory", "error_message": "", "started_at": "2026-11-24T10:00:00Z"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["redeploy", "api", "--wait"]).await;
    assert_eq!(run.code, 7, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["details"]["commands"]["detail"], "fdt deploys api dep7abcd");
    assert_eq!(e["details"]["commands"]["logs"], "fdt logs api --since 2026-11-24T10:00:00Z");
    assert!(e["message"].as_str().unwrap().contains("out_of_memory"));
}

#[tokio::test]
async fn redeploy_after_a_rollback_says_which_image_and_how_to_get_back() {
    let env = Env::new().await.with_org().await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    let old = format!("sha256:{}", "3".repeat(64));
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "api-acme", "name": "api", "status": "live", "current_deployment_id": "rb1"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments")))
        .respond_with(ok(json!([
            {"id": "rb1", "status": "live", "source": "rollback", "image_tag": "v1.0.0", "image_digest": old},
            {"id": "dep0", "status": "superseded", "source": "registry_push", "image_tag": HEAD, "image_digest": DIGEST_LIVE},
        ])))
        .mount(&env.server)
        .await;
    let dry = env.run(&["redeploy", "api", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let out = dry.json();
    assert_eq!(out["image"]["deployment_id"], "rb1");
    assert_eq!(out["newer_image"]["deployment_id"], "dep0");
    assert!(dry.stderr.contains("fdt deploy api-acme"), "{}", dry.stderr);
    assert!(dry.stderr.contains("rollback"), "{}", dry.stderr);
}

#[tokio::test]
async fn service_delete_warns_about_what_stays_in_the_repo() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    Mock::given(method("DELETE"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": SVC, "status": "deleting"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["service", "delete", "api", "--confirm", "api-acme", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let l = dry.json()["github_leftovers"].clone();
    assert_eq!(l["workflow_path"], ".github/workflows/foundathyon.yml");
    assert_eq!(l["secret_name"], "FOUNDATHYON_REGISTRY_TOKEN");
    assert_eq!(l["remove"][1], "gh secret delete FOUNDATHYON_REGISTRY_TOKEN --repo acme/api");
    assert!(dry.stderr.contains("cada push a main"), "{}", dry.stderr);
    let run = env.run(&["service", "delete", "api", "--confirm", "api-acme"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "deleting");
    assert_eq!(run.json()["github_leftovers"]["repository"], "acme/api");
}

/// A service that shares its app (and so the workflow file and the secret)
/// with others must not be told to remove them.
#[tokio::test]
async fn service_delete_does_not_say_to_remove_what_other_services_of_the_app_use() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([
            {"id": SVC, "slug": "api-acme", "name": "api", "status": "live", "branch": "develop", "auto_deploy": true,
             "app_id": "app-1", "app": {"repository_full_name": "acme/api"}},
            {"id": "svc-2", "slug": "api-main-acme", "name": "api main", "status": "live", "branch": "main", "app_id": "app-1"},
            {"id": "svc-3", "slug": "gone-acme", "name": "gone", "status": "deleting", "branch": "old", "app_id": "app-1"},
            {"id": "svc-4", "slug": "other-acme", "name": "other", "status": "live", "branch": "main", "app_id": "app-2"},
        ])))
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": SVC, "status": "deleting",
            "workflow": {"mode": "commit", "status": "failed", "error": {"code": "branch_protected", "message": "branch protegida"}}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["service", "delete", "api", "--confirm", "api-acme", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let l = dry.json()["github_leftovers"].clone();
    assert_eq!(l["shared_with"], 1);
    assert_eq!(l["remove"], json!([]));
    assert!(dry.stderr.contains("No los quites"), "{}", dry.stderr);
    assert!(!dry.stderr.contains("gh secret delete"), "{}", dry.stderr);

    let run = env.run(&["service", "delete", "api", "--confirm", "api-acme"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["github_leftovers"]["remove"], json!([]));
    assert!(!run.stderr.contains("gh secret delete"), "{}", run.stderr);
    assert!(run.stderr.contains("branch protegida"), "{}", run.stderr);
}

#[tokio::test]
async fn env_set_takes_a_leading_slug_as_the_service_and_waits_for_the_restart() {
    let env = Env::new().await.with_org().await;
    live_with_history(&env).await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET"))
        .and(path(format!("{base}/env")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("{base}/env")))
        .and(body_json(json!({"vars": [{"key": "FOO", "value": "1", "is_secret": false}]})))
        .respond_with(ok(json!({"vars": [{"key": "FOO", "value": "1", "is_secret": false}],
            "deployment": {"id": "env1", "status": "queued", "source": "env_change"}, "deployment_skipped_reason": null})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/env1")))
        .respond_with(ok(json!({"deployment": {"id": "env1", "status": "live", "source": "env_change"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["env", "set", "api-acme", "FOO=1", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["deployment"]["status"], "live");
    assert!(run.stderr.contains("lo tomo como el servicio"), "{}", run.stderr);
    // Something that is neither KEY=VALUE nor a variable name says the right form.
    let bad = env.run(&["env", "set", "FOO=1", "tienda-web", "-s", "api"]).await;
    assert_eq!(bad.code, 2, "{}", bad.stderr);
    assert!(bad.error()["hint"].as_str().unwrap().contains("fdt env set KEY=VALUE"), "{}", bad.stderr);
}

#[tokio::test]
async fn logs_since_explains_the_accepted_formats() {
    let env = Env::new().await;
    let run = env.run(&["logs", "api", "--since", "ayer", "--json"]).await;
    assert_eq!(run.code, 2);
    let message = run.error()["message"].as_str().unwrap().to_owned();
    assert!(message.contains("ayer") && message.contains("10m") && message.contains("2026-11-23T10:00:00Z"), "{message}");
}

#[tokio::test]
async fn a_paused_service_is_called_out_in_show_and_status() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "api-acme", "name": "api", "status": "paused",
            "paused_at": "2026-11-24T09:00:00Z", "url": "https://api-acme.foundathyon.dev"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}")))
        .respond_with(ok(json!({"id": SVC, "slug": "api-acme", "status": "paused"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!([])))
        .mount(&env.server)
        .await;
    let show = env.run(&["service", "show", "api"]).await;
    assert_eq!(show.code, 0, "{}", show.stderr);
    assert!(show.stderr.contains("pausado") && show.stderr.contains("502"), "{}", show.stderr);
    let status = env.run(&["status"]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
    assert!(status.stderr.contains("fdt service resume api-acme"), "{}", status.stderr);
}

// ---------------------------------------------------------------- domains

const DOMAIN: &str = "55555555-5555-5555-5555-555555555555";

fn domain(status: &str, last_error: Value) -> Value {
    json!({
        "id": DOMAIN, "hostname": "acme.com", "apex": true, "status": status, "last_error": last_error,
        "target": "acme-com-7f3k.edge.foundathyon.dev",
        "checks": {"ownership": false, "traffic": false, "last_checked_at": null, "next_check_at": null},
        "certificate": null,
        "dns_records": [
            {"purpose": "traffic", "type": "ALIAS", "name": "acme.com", "host_label": "@", "value": "acme-com-7f3k.edge.foundathyon.dev", "ok": false},
            {"purpose": "ownership", "type": "TXT", "name": "_foundathyon.acme.com", "host_label": "_foundathyon", "value": "fd-verify=abc", "ok": true}
        ],
        "routes": [{"id": "r1", "path_prefix": "/", "service_id": SVC, "service_name": "API", "strip_prefix": false}],
    })
}

async fn with_domains(env: &Env, domains: Value, limit: i64) {
    let used = domains.as_array().map_or(0, Vec::len);
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/domains")))
        .respond_with(ok(json!({"domains": domains, "limit": limit, "used": used})))
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn domains_add_resolves_the_services_and_sends_the_routes() {
    let env = Env::new().await.with_org().await.with_service().await;
    with_domains(&env, json!([]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains")))
        .and(body_json(json!({"hostname": "acme.com", "routes": [
            {"path_prefix": "/", "service_id": SVC, "strip_prefix": false},
            {"path_prefix": "/api", "service_id": SVC, "strip_prefix": true}
        ]})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data": domain("pending_dns", Value::Null)})))
        .expect(1)
        .mount(&env.server)
        .await;

    let dry = env.run(&["domains", "add", "ACME.com.", "--route", "/=api", "-r", "/api=api", "--strip-prefix", "/api", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["body"]["hostname"], "acme.com");
    assert_eq!(dry.json()["limit"], 5);

    let added = env.run(&["domains", "add", "acme.com", "--route", "/=api", "-r", "/api=api", "--strip-prefix", "/api"]).await;
    assert_eq!(added.code, 0, "{}", added.stderr);
    let data = added.json();
    assert_eq!(data["status"], "pending_dns");
    assert_eq!(data["dns_records"][0]["type"], "ALIAS");
    assert!(added.stderr.contains("fdt domains verify acme.com --wait"), "{}", added.stderr);

    let bad = env.run(&["domains", "add", "https://acme.com", "-s", "api"]).await;
    assert_eq!(bad.code, 2);
    let strip = env.run(&["domains", "add", "acme.com", "--route", "/=api", "--strip-prefix", "/v1"]).await;
    assert_eq!(strip.code, 2, "a --strip-prefix that is not a route");
    let prefix = env.run(&["domains", "add", "acme.com", "--route", "/api/=api"]).await;
    assert_eq!(prefix.code, 2, "trailing slash");
    let missing = env.run(&["domains", "add", "acme.com", "--route", "/=nada"]).await;
    assert_eq!(missing.code, 5, "unknown service");
}

#[tokio::test]
async fn domains_add_without_quota_exits_6_before_sending() {
    let env = Env::new().await.with_org().await.with_service().await;
    with_domains(&env, json!([]), 0).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains")))
        .respond_with(ok(json!({})))
        .expect(0)
        .mount(&env.server)
        .await;
    for args in [&["domains", "add", "acme.com", "-s", "api"][..], &["domains", "add", "acme.com", "-s", "api", "--dry-run"][..]] {
        let run = env.run(args).await;
        assert_eq!(run.code, 6, "{}", run.stderr);
        assert_eq!(run.error()["scope"], "quota.custom_domains_exceeded");
        assert!(run.error()["message"].as_str().unwrap().contains("no están en el plan"));
    }
}

#[tokio::test]
async fn domains_taken_and_existing_ones_say_what_to_do() {
    let env = Env::new().await.with_org().await.with_service().await;
    with_domains(&env, json!([domain("active", Value::Null)]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains")))
        .respond_with(err(409, "deploy.domain_taken"))
        .mount(&env.server)
        .await;
    let existing = env.run(&["domains", "add", "acme.com", "-s", "api"]).await;
    assert_eq!(existing.code, 1);
    assert!(existing.error()["hint"].as_str().unwrap().contains("--if-not-exists"));
    let again = env.run(&["domains", "add", "acme.com", "-s", "api", "--if-not-exists"]).await;
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert_eq!(again.json()["id"], DOMAIN);
    let taken = env.run(&["domains", "add", "app.otra.com", "-s", "api"]).await;
    assert_eq!(taken.code, 1);
    assert_eq!(taken.error()["scope"], "deploy.domain_taken");
    assert!(taken.error()["hint"].as_str().unwrap().contains("otra organización"), "{}", taken.stderr);
}

#[tokio::test]
async fn domains_verify_waits_until_active_or_reports_the_reason() {
    let env = Env::new().await.with_org().await;
    with_domains(&env, json!([domain("pending_dns", Value::Null)]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}/verify")))
        .respond_with(ok(domain("issuing", Value::Null)))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}")))
        .respond_with(ok(domain("active", Value::Null)))
        .mount(&env.server)
        .await;
    let run = env.run(&["domains", "verify", "acme.com", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "active");

    let failed = Env::new().await.with_org().await;
    with_domains(&failed, json!([domain("failed", json!("dns_timeout"))]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}/verify")))
        .respond_with(ok(domain("failed", json!("caa_blocks_letsencrypt"))))
        .mount(&failed.server)
        .await;
    let run = failed.run(&["domains", "verify", DOMAIN, "--wait"]).await;
    assert_eq!(run.code, 1);
    assert_eq!(run.error()["details"]["last_error"], "caa_blocks_letsencrypt");
    assert!(run.error()["message"].as_str().unwrap().contains("letsencrypt.org"));

    let soon = Env::new().await.with_org().await;
    with_domains(&soon, json!([domain("pending_dns", Value::Null)]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}/verify")))
        .respond_with(err(429, "deploy.verify_too_soon"))
        .mount(&soon.server)
        .await;
    let run = soon.run(&["domains", "verify", "acme.com"]).await;
    assert_eq!(run.code, 1);
    assert!(run.error()["hint"].as_str().unwrap().contains("10 s"));
}

#[tokio::test]
async fn domains_verify_timeout_lists_the_missing_records() {
    let env = Env::new().await.with_org().await;
    with_domains(&env, json!([domain("pending_dns", Value::Null)]), 5).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}/verify")))
        .respond_with(ok(domain("pending_dns", Value::Null)))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}")))
        .respond_with(ok(domain("pending_dns", Value::Null)))
        .mount(&env.server)
        .await;
    let run = env.run(&["domains", "verify", "acme.com", "--wait", "--timeout", "1s"]).await;
    assert_eq!(run.code, 8, "{}", run.stderr);
    let missing = run.error()["details"]["missing_records"].clone();
    assert_eq!(missing.as_array().unwrap().len(), 1, "the TXT is ok, only the ALIAS is missing: {missing}");
    assert!(missing[0].as_str().unwrap().starts_with("ALIAS acme.com"));
}

#[tokio::test]
async fn domains_routes_set_and_remove() {
    let env = Env::new().await.with_org().await.with_service().await;
    with_domains(&env, json!([domain("active", Value::Null)]), 5).await;
    Mock::given(method("PUT"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}/routes")))
        .and(body_json(json!({"routes": [{"path_prefix": "/", "service_id": SVC, "strip_prefix": false}]})))
        .respond_with(ok(domain("active", Value::Null)))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/organizations/{ORG}/deploy/domains/{DOMAIN}")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&env.server)
        .await;
    let set = env.run(&["domains", "routes", "set", "acme.com", "--route", "/=api"]).await;
    assert_eq!(set.code, 0, "{}", set.stderr);
    let unconfirmed = env.run(&["domains", "remove", "acme.com"]).await;
    assert_eq!(unconfirmed.code, 2);
    assert_eq!(unconfirmed.error()["hint"], "--confirm acme.com");
    let dry = env.run(&["domains", "remove", "acme.com", "--confirm", "acme.com", "--dry-run"]).await;
    assert_eq!(dry.json()["method"], "DELETE");
    let done = env.run(&["domains", "remove", "acme.com", "--confirm", "acme.com"]).await;
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert_eq!(done.json()["deleted"], DOMAIN);
    assert!(done.stderr.contains("registros DNS"), "{}", done.stderr);
}

#[tokio::test]
async fn domains_through_a_gateway_without_the_routes_say_so() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/domains")))
        .respond_with(ResponseTemplate::new(404).set_body_string("404 page not found"))
        .mount(&env.server)
        .await;
    let run = env.run(&["domains", "list"]).await;
    assert_eq!(run.code, 5);
    assert!(run.error()["message"].as_str().unwrap().contains("gateway"), "{}", run.stderr);
}

// ---------------------------------------------------------------- backups

const BACKUP: &str = "66666666-6666-6666-6666-666666666666";

async fn with_db(env: &Env, status: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [{"id": DB, "name": "tienda-pg", "engine": "postgres", "status": status}],
            "limit": 3, "used": 1, "engines": ["postgres", "mongo"]})))
        .mount(&env.server)
        .await;
}

fn backups_view(enabled: bool, status: &str) -> Value {
    json!({
        "available": true,
        "policy": {"enabled": enabled, "interval_minutes": if enabled { 1440 } else { 0 }, "max_copies": if enabled { 7 } else { 0 }, "next_at": null},
        "limits": {"min_interval_minutes": 60, "max_copies": 14},
        "backups": [{"id": BACKUP, "kind": "manual", "status": status, "size_bytes": 2048, "engine": "postgres",
            "engine_version": "16", "error_code": null, "created_by": "u1", "created_at": "2026-12-09T10:00:00Z", "finished_at": null}],
    })
}

#[tokio::test]
async fn db_backups_create_waits_until_it_succeeds() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    let backups = format!("/organizations/{ORG}/deploy/databases/{DB}/backups");
    Mock::given(method("POST"))
        .and(path(&backups))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": BACKUP, "kind": "manual", "status": "pending"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(&backups))
        .respond_with(ok(backups_view(false, "succeeded")))
        .mount(&env.server)
        .await;
    let list = env.run(&["db", "backups", "list", "tienda-pg"]).await;
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.json()["backups"][0]["id"], BACKUP);
    let run = env.run(&["db", "backups", "create", "tienda-pg", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "succeeded");
}

#[tokio::test]
async fn db_backups_restore_needs_the_name_and_a_good_backup() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    let backups = format!("/organizations/{ORG}/deploy/databases/{DB}/backups");
    Mock::given(method("GET")).and(path(&backups)).respond_with(ok(backups_view(true, "succeeded"))).mount(&env.server).await;
    Mock::given(method("POST"))
        .and(path(format!("{backups}/{BACKUP}/restore")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": DB, "name": "tienda-pg", "status": "restoring"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}")))
        .respond_with(ok(json!({"id": DB, "name": "tienda-pg", "status": "ready", "error_message": ""})))
        .mount(&env.server)
        .await;
    let none = env.run(&["db", "backups", "restore", "tienda-pg", "666666"]).await;
    assert_eq!(none.code, 2);
    assert_eq!(none.error()["hint"], "--confirm tienda-pg");
    assert!(none.stderr.contains("reemplaza TODOS los datos"), "{}", none.stderr);
    let dry = env.run(&["db", "backups", "restore", "tienda-pg", "666666", "--confirm", "tienda-pg", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert!(dry.json()["path"].as_str().unwrap().ends_with("/restore"));
    let run = env.run(&["db", "backups", "restore", "tienda-pg", "666666", "--confirm", "tienda-pg", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "ready");

    let failed = Env::new().await.with_org().await;
    with_db(&failed, "ready").await;
    Mock::given(method("GET")).and(path(&backups)).respond_with(ok(backups_view(true, "failed"))).mount(&failed.server).await;
    let run = failed.run(&["db", "backups", "restore", "tienda-pg", BACKUP, "--confirm", "tienda-pg"]).await;
    assert_eq!(run.code, 2, "a failed backup is refused before sending");
}

#[tokio::test]
async fn db_backups_policy_shows_and_turns_on_with_both_values() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    let backups = format!("/organizations/{ORG}/deploy/databases/{DB}/backups");
    Mock::given(method("GET")).and(path(&backups)).respond_with(ok(backups_view(false, "succeeded"))).mount(&env.server).await;
    Mock::given(method("PUT"))
        .and(path(format!("{backups}/policy")))
        .and(body_json(json!({"enabled": true, "interval_minutes": 360, "max_copies": 3})))
        .respond_with(ok(backups_view(true, "succeeded")))
        .expect(1)
        .mount(&env.server)
        .await;
    let show = env.run(&["db", "backups", "policy", "tienda-pg"]).await;
    assert_eq!(show.code, 0, "{}", show.stderr);
    assert_eq!(show.json()["limits"]["max_copies"], 14);
    let half = env.run(&["db", "backups", "policy", "tienda-pg", "--enable", "--every", "6h"]).await;
    assert_eq!(half.code, 2, "the first time it needs --copies too");
    let on = env.run(&["db", "backups", "policy", "tienda-pg", "--enable", "--every", "6h", "--copies", "3"]).await;
    assert_eq!(on.code, 0, "{}", on.stderr);
    assert_eq!(on.json()["policy"]["enabled"], true);
}

#[tokio::test]
async fn db_create_with_backups_and_undelete_from_the_trash() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .and(body_json(json!({"engine": "mongo", "name": "tienda-mongo", "backups": {"enabled": true, "interval_minutes": 1440, "max_copies": 7}})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data": {"id": "new", "name": "tienda-mongo", "status": "provisioning"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let created = env.run(&["db", "create", "tienda-mongo", "--engine", "mongo", "--backups-every", "1d", "--backup-copies", "7"]).await;
    assert_eq!(created.code, 0, "{}", created.stderr);

    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/trash")))
        .respond_with(ok(json!([{"kind": "database", "id": "77777777-7777-7777-7777-777777777777", "name": "vieja", "engine": "postgres",
            "trashed_at": "2026-12-09T10:00:00Z", "purge_at": "2026-12-10T10:00:00Z", "restorable": true}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/77777777-7777-7777-7777-777777777777/undelete")))
        .and(body_json(json!({"name": "vieja-2"})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "data": {"id": "77777777-7777-7777-7777-777777777777", "name": "vieja-2", "status": "restoring"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let trash = env.run(&["db", "trash"]).await;
    assert_eq!(trash.code, 0, "{}", trash.stderr);
    assert_eq!(trash.json()[0]["name"], "vieja");
    let back = env.run(&["db", "undelete", "vieja", "--name", "vieja-2"]).await;
    assert_eq!(back.code, 0, "{}", back.stderr);
    assert_eq!(back.json()["status"], "restoring");
}

// ---------------------------------------------------------------- db ownership

async fn with_project_and_db(env: &Env) {
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    with_db(env, "ready").await;
}

#[tokio::test]
async fn db_unlink_is_hidden_but_still_works_and_explains_the_new_rule() {
    let env = Env::new().await.with_org().await;
    with_project_and_db(&env).await;
    let help = env.run(&["db", "--help"]).await;
    assert!(!help.stdout.contains("unlink"), "{}", help.stdout);
    let top = env.run(&["--help"]).await;
    assert!(!top.stdout.contains("unlink · connect"), "{}", top.stdout);

    Mock::given(method("DELETE"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/databases/{DB}")))
        .respond_with(err(409, "deploy.database_unlink_forbidden"))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["db", "unlink", "tienda-pg", "-p", "tienda", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["method"], "DELETE");
    let run = env.run(&["db", "unlink", "tienda-pg", "-p", "tienda"]).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert_eq!(run.error()["scope"], "deploy.database_unlink_forbidden");
    assert!(run.error()["hint"].as_str().unwrap().contains("fdt db delete"));
}

#[tokio::test]
async fn db_link_to_a_second_project_explains_that_a_database_has_one_project() {
    let env = Env::new().await.with_org().await;
    with_project_and_db(&env).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/databases")))
        .respond_with(err(409, "deploy.database_in_another_project"))
        .mount(&env.server)
        .await;
    let run = env.run(&["db", "link", "tienda-pg", "-p", "tienda"]).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(run.error()["hint"].as_str().unwrap().contains("un solo proyecto"));
}

#[tokio::test]
async fn db_rename_patches_only_the_name() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    Mock::given(method("PATCH"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}")))
        .and(wiremock::matchers::body_json(json!({"name": "tienda-main"})))
        .respond_with(ok(json!({"id": DB, "name": "tienda-main"})))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["db", "rename", "tienda-pg", " tienda-main ", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["method"], "PATCH");
    assert_eq!(dry.json()["body"]["name"], "tienda-main");
    let run = env.run(&["db", "rename", "tienda-pg", "tienda-main"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["name"], "tienda-main");
    let empty = env.run(&["db", "rename", "tienda-pg", " "]).await;
    assert_eq!(empty.code, 2);
}

#[tokio::test]
async fn db_rename_surfaces_the_core_errors() {
    for (status, scope) in [(400, "deploy.database_name_invalid"), (409, "deploy.database_name_taken"), (409, "deploy.database_not_ready")] {
        let env = Env::new().await.with_org().await;
        with_db(&env, "ready").await;
        Mock::given(method("PATCH"))
            .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}")))
            .respond_with(err(status, scope))
            .mount(&env.server)
            .await;
        let run = env.run(&["db", "rename", "tienda-pg", "otro"]).await;
        assert_eq!(run.error()["scope"], scope, "{}", run.stderr);
        assert!(run.error()["hint"].is_string(), "{scope} has a hint");
    }
}

#[tokio::test]
async fn database_name_taken_hints_differ_for_rename_and_create() {
    let env = Env::new().await.with_org().await;
    with_db(&env, "ready").await;
    Mock::given(method("PATCH"))
        .and(path(format!("/organizations/{ORG}/deploy/databases/{DB}")))
        .respond_with(err(409, "deploy.database_name_taken"))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(err(409, "deploy.database_name_taken"))
        .mount(&env.server)
        .await;
    let rename = env.run(&["db", "rename", "tienda-pg", "otro"]).await;
    assert_eq!(rename.error()["scope"], "deploy.database_name_taken", "{}", rename.stderr);
    let hint = rename.error()["hint"].as_str().unwrap().to_owned();
    assert!(hint.contains("«otro»") && hint.contains("otro nombre"), "{hint}");
    assert!(!hint.contains("--if-not-exists"), "{hint}");
    let create = env.run(&["db", "create", "nueva"]).await;
    assert_eq!(create.error()["scope"], "deploy.database_name_taken", "{}", create.stderr);
    assert!(create.error()["hint"].as_str().unwrap().contains("--if-not-exists"));
}

// ---------------------------------------------------------------- environments

const E_PROD: &str = "55555555-5555-5555-5555-555555555555";
const E_DEV: &str = "66666666-6666-6666-6666-666666666666";
const SVC_DEV: &str = "77777777-7777-7777-7777-777777777777";
const DB_DEV: &str = "88888888-8888-8888-8888-888888888888";

fn environments_body(enabled: bool) -> Value {
    json!({"enabled": enabled, "environments": [
        {"id": E_PROD, "project_id": PROJECT, "name": "production", "slug": "production", "is_default": true,
         "resources": {"deploy_service_ids": [SVC], "database_ids": [DB], "service_ids": []}},
        {"id": E_DEV, "project_id": PROJECT, "name": "dev", "slug": "dev", "is_default": false,
         "resources": {"deploy_service_ids": [SVC_DEV], "database_ids": [DB_DEV], "service_ids": []}},
    ]})
}

/// One project «Tienda» with production (api, pg) and dev (api-dev, pg-dev),
/// both services of the app «acme/api».
async fn with_environments(env: Env, enabled: bool) -> Env {
    let env = env.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/projects/{PROJECT}/environments")))
        .respond_with(ok(environments_body(enabled)))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([
            {"id": SVC, "slug": "api", "name": "API", "status": "live", "app_id": "app1", "environment_id": E_PROD, "url": "https://api-acme.x"},
            {"id": SVC_DEV, "slug": "api-dev", "name": "API dev", "status": "live", "app_id": "app1", "environment_id": E_DEV, "url": "https://api-dev-acme.x"},
        ])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [
            {"id": DB, "name": "pg", "engine": "postgres", "status": "ready", "project_ids": [PROJECT]},
            {"id": DB_DEV, "name": "pg-dev", "engine": "postgres", "status": "ready", "project_ids": [PROJECT]},
        ], "used": 2, "limit": 5, "engines": ["postgres"]})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "api", "repository": {"full_name": "acme/api"}, "project_ids": [PROJECT]}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/subdomain")))
        .respond_with(ok(json!({"suffix": "acme", "domain": "foundathyon.dev"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}")))
        .respond_with(ok(json!({"id": ORG, "name": "Acme"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/apps")))
        .respond_with(ok(json!([{"id": "app1"}])))
        .mount(&env.server)
        .await;
    env
}

fn write_link(env: &Env, environment: Option<&str>) {
    let mut raw = format!("org = \"{ORG}\"\norg_name = \"Acme\"\nproject = \"{PROJECT}\"\nproject_name = \"Tienda\"\nservice = \"{SVC}\"\nservice_name = \"api\"\n");
    if let Some(e) = environment {
        raw.push_str(&format!("environment = \"{e}\"\nenvironment_name = \"x\"\n"));
    }
    std::fs::write(env.cwd.path().join(".fdt.toml"), raw).unwrap();
}

fn slugs(run: &Run) -> Vec<String> {
    run.json().as_array().unwrap().iter().map(|v| v["slug"].as_str().unwrap().to_owned()).collect()
}

async fn requests_to(env: &Env, verb: &str) -> Vec<wiremock::Request> {
    env.server.received_requests().await.unwrap().into_iter().filter(|r| r.method.as_str() == verb).collect()
}

#[tokio::test]
async fn environment_list_shows_counts_and_says_when_they_are_off() {
    let env = with_environments(Env::new().await, true).await;
    let run = env.run(&["environment", "list", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["enabled"], true);
    assert_eq!(out["project"]["name"], "Tienda");
    assert_eq!(out["environments"][1]["slug"], "dev");

    let off = with_environments(Env::new().await, false).await;
    let run = off.run(&["environment", "list", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["enabled"], false);
    assert!(run.stderr.contains("no tiene environments activados"), "{}", run.stderr);

    // No project and nobody to ask: the flag that is missing.
    let missing = env.run(&["environment", "list", "--no-input"]).await;
    assert_eq!(missing.code, 2, "{}", missing.stderr);
    assert!(missing.error()["message"].as_str().unwrap().contains("--project"));
}

#[tokio::test]
async fn environment_writes_fail_clearly_when_the_org_has_none() {
    let env = with_environments(Env::new().await, false).await;
    for args in [
        &["environment", "create", "staging", "-p", "tienda"][..],
        &["environment", "rename", "dev", "qa", "-p", "tienda"],
        &["environment", "set-default", "dev", "-p", "tienda"],
        &["environment", "delete", "dev", "-p", "tienda", "--confirm", "dev"],
        &["service", "move", "api", "--to", "dev"],
        &["db", "create", "nueva", "-p", "tienda", "--environment", "dev"],
        &["service", "create", "--repo", "acme/api", "--name", "api-qa", "--environment", "dev"],
    ] {
        let run = env.run(args).await;
        assert_eq!(run.code, 4, "{args:?}: {}", run.stderr);
        let e = run.error();
        assert_eq!(e["scope"], "projects.environments.disabled", "{args:?}");
        assert!(e["message"].as_str().unwrap().contains("no tiene environments activados"), "{e}");
    }
    for verb in ["POST", "PATCH", "PUT", "DELETE"] {
        assert!(requests_to(&env, verb).await.is_empty(), "nothing was written ({verb})");
    }
}

#[tokio::test]
async fn environment_create_rename_set_default_and_delete() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("POST"))
        .and(path(format!("/projects/{PROJECT}/environments")))
        .and(body_json(json!({"name": "staging"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data":
            {"id": "e-stg", "name": "staging", "slug": "staging", "is_default": false}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["environment", "create", "staging", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["created"], true);
    // --if-not-exists returns the one that is there; without it, a clear conflict.
    let again = env.run(&["environment", "create", "Dev", "-p", "tienda", "--if-not-exists"]).await;
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert_eq!((again.json()["id"].as_str(), again.json()["created"].as_bool()), (Some(E_DEV), Some(false)));
    let taken = env.run(&["environment", "create", "dev", "-p", "tienda"]).await;
    assert_eq!(taken.code, 1);
    assert_eq!(taken.error()["scope"], "projects.environments.name_taken");

    Mock::given(method("PATCH"))
        .and(path(format!("/projects/{PROJECT}/environments/{E_DEV}")))
        .and(body_json(json!({"name": "qa"})))
        .respond_with(ok(json!({"id": E_DEV, "name": "qa", "slug": "qa"})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["environment", "rename", "dev", "qa", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    Mock::given(method("PATCH"))
        .and(path(format!("/projects/{PROJECT}/environments/{E_DEV}")))
        .and(body_json(json!({"is_default": true})))
        .respond_with(ok(json!({"id": E_DEV, "name": "dev", "is_default": true})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["environment", "set-default", "dev", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    // Already the default: nothing to send.
    let run = env.run(&["environment", "set-default", "production", "-p", "tienda"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);

    // Delete: not empty → said before asking; needs the exact name; picks the successor.
    let busy = env.run(&["environment", "delete", "dev", "-p", "tienda", "--confirm", "dev"]).await;
    assert_eq!(busy.code, 1, "{}", busy.stderr);
    assert_eq!(busy.error()["scope"], "projects.environments.not_empty");
    assert!(busy.error()["hint"].as_str().unwrap().contains("fdt service move"));
    assert!(requests_to(&env, "DELETE").await.is_empty());
}

#[tokio::test]
async fn environment_delete_confirms_and_sends_the_new_default() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}])))
        .mount(&env.server)
        .await;
    let empty = json!({"deploy_service_ids": [], "database_ids": [], "service_ids": []});
    Mock::given(method("GET"))
        .and(path(format!("/projects/{PROJECT}/environments")))
        .respond_with(ok(json!({"enabled": true, "environments": [
            {"id": E_PROD, "name": "production", "slug": "production", "is_default": true, "resources": empty},
            {"id": E_DEV, "name": "dev", "slug": "dev", "is_default": false, "resources": empty},
            {"id": "e-qa", "name": "qa", "slug": "qa", "is_default": false, "resources": empty},
        ]})))
        .mount(&env.server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/projects/{PROJECT}/environments/{E_PROD}")))
        .and(query_param("new_default_id", "e-qa"))
        .respond_with(ok(json!({"deleted_id": E_PROD, "default_environment": {"id": "e-qa", "name": "qa"}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let no_confirm = env.run(&["environment", "delete", "production", "-p", "tienda", "--new-default", "qa"]).await;
    assert_eq!(no_confirm.code, 2, "{}", no_confirm.stderr);
    assert_eq!(no_confirm.error()["kind"], "confirmation_required");
    let wrong = env.run(&["environment", "delete", "dev", "-p", "tienda", "--confirm", "dev", "--new-default", "qa"]).await;
    assert_eq!(wrong.code, 2, "--new-default only with the default: {}", wrong.stderr);
    let dry = env.run(&["environment", "delete", "production", "-p", "tienda", "--confirm", "production", "--new-default", "qa", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert!(dry.json()["path"].as_str().unwrap().ends_with("?new_default_id=e-qa"));
    assert!(requests_to(&env, "DELETE").await.is_empty(), "a dry run sends nothing");
    let run = env.run(&["environment", "delete", "production", "-p", "tienda", "--confirm", "production", "--new-default", "qa"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["default_environment"]["name"], "qa");
}

#[tokio::test]
async fn lists_keep_to_the_environment_by_priority() {
    let env = with_environments(Env::new().await, true).await;
    // Nothing chosen: every environment.
    assert_eq!(slugs(&env.run(&["service", "list"]).await), ["api", "api-dev"]);
    // The flag, across the org's projects.
    let run = env.run(&["service", "list", "--environment", "dev"]).await;
    assert_eq!(slugs(&run), ["api-dev"]);
    assert!(run.stderr.contains("Solo el environment «dev» (--environment)"), "{}", run.stderr);
    // .fdt.toml < FDT_ENVIRONMENT < --environment.
    write_link(&env, Some(E_PROD));
    assert_eq!(slugs(&env.run(&["service", "list"]).await), ["api"]);
    let var = env.run_with(&["service", "list"], &[("FDT_TOKEN", TOKEN), ("FDT_ENVIRONMENT", "dev")], None).await;
    assert_eq!(slugs(&var), ["api-dev"]);
    assert!(var.stderr.contains("(FDT_ENVIRONMENT)"), "{}", var.stderr);
    let flag = env.run_with(&["service", "list", "--environment", "production"], &[("FDT_TOKEN", TOKEN), ("FDT_ENVIRONMENT", "dev")], None).await;
    assert_eq!(slugs(&flag), ["api"]);

    // Databases too: in the linked project…
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects/{PROJECT}/databases")))
        .respond_with(ok(json!([{"id": DB, "name": "pg"}, {"id": DB_DEV, "name": "pg-dev"}])))
        .mount(&env.server)
        .await;
    let in_project = env.run(&["db", "list"]).await;
    assert_eq!(in_project.code, 0, "{}", in_project.stderr);
    assert_eq!(in_project.json(), json!([{"id": DB, "name": "pg"}]), "the linked production");
    // …and in the org, where used/limit stay the org's.
    std::fs::remove_file(env.cwd.path().join(".fdt.toml")).unwrap();
    let dbs = env.run(&["db", "list", "--environment", "dev"]).await;
    assert_eq!(dbs.code, 0, "{}", dbs.stderr);
    let out = dbs.json();
    assert_eq!(out["databases"].as_array().unwrap().len(), 1);
    assert_eq!(out["databases"][0]["name"], "pg-dev");
    assert_eq!(out["used"], 2);

    // An environment that does not exist.
    let none = env.run(&["service", "list", "--environment", "staging"]).await;
    assert_eq!(none.code, 5, "{}", none.stderr);
    assert_eq!(none.error()["scope"], "projects.environments.not_found");
}

#[tokio::test]
async fn context_shows_the_environment_and_where_it_comes_from() {
    let env = with_environments(Env::new().await, true).await;
    let c = env.run(&["context"]).await.json();
    assert_eq!((c["environment"].clone(), c["environment_source"].clone()), (Value::Null, json!("ninguno")));
    write_link(&env, None);
    assert_eq!(env.run(&["context"]).await.json()["environment_source"], "el de por defecto del proyecto");
    write_link(&env, Some(E_DEV));
    let c = env.run(&["context"]).await.json();
    assert_eq!((c["environment"].as_str(), c["environment_source"].as_str()), (Some("x"), Some(".fdt.toml")));
    let c = env.run_with(&["context"], &[("FDT_TOKEN", TOKEN), ("FDT_ENVIRONMENT", "qa")], None).await.json();
    assert_eq!((c["environment"].as_str(), c["environment_source"].as_str()), (Some("qa"), Some("FDT_ENVIRONMENT")));
    let c = env.run_with(&["context", "--environment", "prod"], &[("FDT_TOKEN", TOKEN), ("FDT_ENVIRONMENT", "qa")], None).await.json();
    assert_eq!((c["environment"].as_str(), c["environment_source"].as_str()), (Some("prod"), Some("--environment")));
}

#[tokio::test]
async fn names_resolve_inside_the_environment_and_slugs_keep_working() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}")))
        .respond_with(ok(json!({"id": SVC, "slug": "api"})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC_DEV}")))
        .respond_with(ok(json!({"id": SVC_DEV, "slug": "api-dev"})))
        .mount(&env.server)
        .await;
    // -s <slug> without an environment: as always.
    assert_eq!(env.run(&["service", "show", "-s", "api"]).await.json()["id"], SVC);
    // An explicit environment fences: the slug is in another one.
    let fenced = env.run(&["service", "show", "api", "--environment", "dev"]).await;
    assert_eq!(fenced.code, 5, "{}", fenced.stderr);
    assert!(fenced.error()["message"].as_str().unwrap().contains("no está en el environment «dev»"));
    // From .fdt.toml it is a default, not a fence.
    write_link(&env, Some(E_DEV));
    assert_eq!(env.run(&["service", "show", "-s", "api"]).await.json()["id"], SVC);
    // The linked service plus another environment: the app's service there.
    write_link(&env, None);
    let sibling = env.run(&["service", "show", "--environment", "dev"]).await;
    assert_eq!(sibling.code, 0, "{}", sibling.stderr);
    assert_eq!(sibling.json()["id"], SVC_DEV);
    assert!(sibling.stderr.contains("Uso «api-dev»"), "{}", sibling.stderr);
    // A database outside the explicit environment is not read.
    let db = env.run(&["db", "show", "pg", "--environment", "dev"]).await;
    assert_eq!(db.code, 5, "{}", db.stderr);
}

#[tokio::test]
async fn service_create_adds_another_service_with_name_and_environment() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/services")))
        .and(body_json(json!({"environment_id": E_DEV, "name": "api-qa", "auto_deploy": true, "branch": "develop"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data": {
            "service": {"id": "s-new", "slug": "api-qa-acme", "url": "https://api-qa-acme.foundathyon.dev", "branch": "develop"},
            "workflow": {"status": "committed", "commit_sha": "abc1234"},
            "first_deploy": {"mode": "none", "status": "none"}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/configure")))
        .respond_with(err(500, "never"))
        .expect(0)
        .mount(&env.server)
        .await;
    // Without a name: still refused, saying what is missing.
    let refused = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev"]).await;
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert_eq!(refused.error()["scope"], "fdt.service_exists");
    assert!(refused.error()["message"].as_str().unwrap().contains("falta --name"));
    // --if-not-exists recognizes the one of the environment (not any of the app's).
    let found = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--if-not-exists"]).await;
    assert_eq!(found.code, 0, "{}", found.stderr);
    assert_eq!((found.json()["id"].as_str(), found.json()["created"].as_bool()), (Some(SVC_DEV), Some(false)));
    // Several match and nothing says which: exit 2 with the candidates.
    let ambiguous = env.run(&["service", "create", "--repo", "acme/api", "--if-not-exists"]).await;
    assert_eq!(ambiguous.code, 2, "{}", ambiguous.stderr);
    assert_eq!(ambiguous.error()["details"]["candidates"].as_array().unwrap().len(), 2);
    // A name another service has.
    let taken = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api dev"]).await;
    assert_eq!(taken.error()["scope"], "deploy.service_name_taken");
    // Dry run: the route and body of another service, and the URL it would likely get.
    let dry = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api-qa", "--branch", "develop", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let d = dry.json();
    assert!(d["path"].as_str().unwrap().ends_with("/apps/app1/deploy/services"));
    assert_eq!(d["additional"], true);
    assert_eq!(d["url"], "https://api-qa-acme.foundathyon.dev");
    assert!(d["body"].get("port").is_none() && d["body"].get("workflow_mode").is_none(), "inherits from the first: {d}");
    let image = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api-qa", "--first-deploy", "image:v1.2", "--dry-run"]).await;
    assert_eq!(image.json()["body"]["first_deploy"], json!({"mode": "image", "image": "v1.2"}));
    // --first-deploy is for another service only: the first one builds on the workflow commit.
    let first_only = env.run(&["service", "create", "--repo", "acme/api", "--if-not-exists", "--name", "API", "--first-deploy", "build"]).await;
    assert_eq!(first_only.code, 0, "--if-not-exists finds it before: {}", first_only.stderr);
    // The real one.
    let run = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api-qa", "--branch", "develop", "--if-not-exists"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!((out["created"].as_bool(), out["additional"].as_bool()), (Some(true), Some(true)));
    assert_eq!(out["first_deploy"]["status"], "none");
    assert!(run.stderr.contains("fdt deploy api-qa-acme"), "{}", run.stderr);
}

#[tokio::test]
async fn service_create_puts_the_first_service_in_the_environment() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app2", "name": "web", "repository": {"full_name": "acme/web"}, "project_ids": [PROJECT]}])))
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app2/deploy/configure")))
        .and(body_json(json!({"port": 3000, "memory_mb": 256, "auto_deploy": true, "workflow_mode": "commit", "environment_id": E_DEV})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "data": {
            "service": {"id": "s-web", "slug": "web-abc", "url": "https://web-abc.x"}, "workflow": {"status": "committed"}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let build = env.run(&["service", "create", "--repo", "acme/web", "--first-deploy", "build", "--dry-run"]).await;
    assert_eq!(build.code, 2, "{}", build.stderr);
    assert!(build.error()["message"].as_str().unwrap().contains("--first-deploy solo vale"));
    // The environment of .fdt.toml counts as the one in use.
    write_link(&env, Some(E_DEV));
    let run = env.run(&["service", "create", "--repo", "acme/web"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["additional"], false);
    assert!(run.stderr.contains("en el environment «dev»"), "{}", run.stderr);
}

#[tokio::test]
async fn db_create_goes_to_the_environment_of_the_project() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .and(body_json(json!({"engine": "postgres", "name": "cache", "project_id": PROJECT, "environment_id": E_DEV})))
        .respond_with(ok(json!({"id": "db-new", "name": "cache", "status": "provisioning"})))
        .expect(1)
        .mount(&env.server)
        .await;
    // No project anywhere: the flag that is missing.
    let missing = env.run(&["db", "create", "cache", "--environment", "dev"]).await;
    assert_eq!(missing.code, 2, "{}", missing.stderr);
    assert!(missing.error()["message"].as_str().unwrap().contains("--project"));
    let run = env.run(&["db", "create", "cache", "-p", "tienda", "--environment", "dev"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    // Without an environment the body has none: Core uses the default one.
    let dry = env.run(&["db", "create", "otra", "-p", "tienda", "--dry-run"]).await;
    assert!(dry.json()["body"].get("environment_id").is_none());
}

#[tokio::test]
async fn service_and_db_move_put_the_resource_in_the_target() {
    let env = with_environments(Env::new().await, true).await;
    Mock::given(method("PUT"))
        .and(path(format!("/projects/{PROJECT}/environments/{E_DEV}/resources")))
        .and(body_json(json!({"deploy_service_ids": [SVC]})))
        .respond_with(ok(json!({"id": E_DEV, "name": "dev"})))
        .expect(1)
        .mount(&env.server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/projects/{PROJECT}/environments/{E_PROD}/resources")))
        .and(body_json(json!({"database_ids": [DB_DEV]})))
        .respond_with(ok(json!({"id": E_PROD, "name": "production"})))
        .expect(1)
        .mount(&env.server)
        .await;
    let dry = env.run(&["service", "move", "api", "--to", "dev", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["body"], json!({"deploy_service_ids": [SVC]}));
    let run = env.run(&["service", "move", "api", "--to", "dev"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!((run.json()["moved"].as_bool(), run.json()["from"]["name"].as_str()), (Some(true), Some("production")));
    // Already there: nothing sent.
    let same = env.run(&["service", "move", "api-dev", "--to", "dev"]).await;
    assert_eq!(same.json()["moved"], false);
    let db = env.run(&["db", "move", "pg-dev", "--to", "production"]).await;
    assert_eq!(db.code, 0, "{}", db.stderr);
    let nowhere = env.run(&["db", "move", "pg", "--to", "staging"]).await;
    assert_eq!(nowhere.code, 5, "{}", nowhere.stderr);
}

#[tokio::test]
async fn link_saves_the_environment_and_checks_the_service_is_in_it() {
    let env = with_environments(Env::new().await, true).await;
    let wrong = env.run(&["link", "-p", "tienda", "--environment", "dev", "-s", "api"]).await;
    assert_eq!(wrong.code, 5, "{}", wrong.stderr);
    assert!(!env.cwd.path().join(".fdt.toml").exists());
    let no_project = env.run(&["link", "--environment", "dev"]).await;
    assert_eq!(no_project.code, 2, "{}", no_project.stderr);
    let run = env.run(&["link", "-p", "tienda", "--environment", "dev", "-s", "api-dev"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let raw = std::fs::read_to_string(env.cwd.path().join(".fdt.toml")).unwrap();
    assert!(raw.contains(E_DEV) && raw.contains("environment_name = \"dev\""), "{raw}");
    // And it is used by default from then on.
    assert_eq!(slugs(&env.run(&["service", "list"]).await), ["api-dev"]);
    let c = env.run(&["context"]).await.json();
    assert_eq!((c["environment"].as_str(), c["environment_source"].as_str()), (Some("dev"), Some(".fdt.toml")));

    let off = with_environments(Env::new().await, false).await;
    let disabled = off.run(&["link", "-p", "tienda", "--environment", "production"]).await;
    assert_eq!(disabled.code, 4, "{}", disabled.stderr);
}

// ---------------------------------------------------------------- versions

const REPO_URL: &str = "https://github.com/acme/api.git";
const WORKFLOW_WITH_TAGS: &str = "on:\n  push:\n    branches: [\"main\"]\n    tags: [\"**\"]\n";

/// Runs the system git in `dir` without the user's global or system config.
fn git(env: &Env, dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", env.home.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The cwd as a repo whose origin is github.com/acme/api, with no commits.
fn repo_without_commits(env: &Env) {
    let dir = env.cwd.path();
    git(env, dir, &["init", "--quiet", "-b", "main"]);
    git(env, dir, &["remote", "add", "origin", REPO_URL]);
}

/// The cwd as a repo of github.com/acme/api with `main` pushed to a local
/// bare repository (`insteadOf` sends the GitHub URL there: no network).
/// The returned folder is the remote.
fn pushed_repo(env: &Env, workflow: Option<&str>) -> TempDir {
    let bare = TempDir::new().unwrap();
    git(env, bare.path(), &["init", "--quiet", "--bare", "-b", "main"]);
    repo_without_commits(env);
    let dir = env.cwd.path();
    git(env, dir, &["config", "user.name", "Ana"]);
    git(env, dir, &["config", "user.email", "ana@acme.dev"]);
    git(env, dir, &["config", &format!("url.{}.insteadOf", bare.path().display()), REPO_URL]);
    std::fs::write(dir.join("app.txt"), "v1\n").unwrap();
    if let Some(yaml) = workflow {
        std::fs::create_dir_all(dir.join(".github/workflows")).unwrap();
        std::fs::write(dir.join(".github/workflows/foundathyon.yml"), yaml).unwrap();
    }
    git(env, dir, &["add", "."]);
    git(env, dir, &["commit", "--quiet", "-m", "first"]);
    git(env, dir, &["push", "--quiet", "origin", "main"]);
    bare
}

/// `with_environments` where api (production) has trigger tag and runs v1.3.0.
async fn with_tag_service(env: Env) -> Env {
    let env = with_environments(env, true).await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([
            {"id": SVC, "slug": "api", "name": "API", "status": "live", "app_id": "app1", "environment_id": E_PROD,
             "url": "https://api-acme.x", "trigger": "tag", "current_version": "v1.3.0", "branch": "main", "auto_deploy": true},
            {"id": SVC_DEV, "slug": "api-dev", "name": "API dev", "status": "live", "app_id": "app1", "environment_id": E_DEV,
             "url": "https://api-dev-acme.x", "trigger": "branch", "current_version": null, "branch": "develop", "auto_deploy": true},
        ])))
        .with_priority(2)
        .mount(&env.server)
        .await;
    env
}

fn version_item(version: &str) -> Value {
    json!({"version": version, "digest": format!("sha256:{}", "a".repeat(64)), "commit_sha": "0123456789abcdef0123456789abcdef01234567",
        "pushed_at": "2026-12-12T10:00:00Z", "in_use_by": [{"id": SVC, "name": "API", "environment_id": E_PROD, "environment_name": "production"}]})
}

async fn mount_deploy_version(env: &Env, service: &str, version: &str) {
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{service}/deploy-version")))
        .and(body_json(json!({"version": version})))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "status_code": 202,
            "data": {"id": "dep9", "service_id": service, "status": "queued", "source": "version", "version": version}})))
        .mount(&env.server)
        .await;
}

#[tokio::test]
async fn versions_lists_the_app_of_the_repo_and_where_each_one_runs() {
    let env = with_tag_service(Env::new().await).await;
    repo_without_commits(&env);
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/versions")))
        .and(query_param("q", "1.4"))
        .and(query_param("limit", "5"))
        .respond_with(ok(json!({"items": [version_item("v1.4.0")], "total": 7})))
        .expect(2)
        .mount(&env.server)
        .await;
    let run = env.run(&["versions", "-q", "1.4", "-n", "5"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["app"]["repository"], "acme/api");
    assert_eq!(out["total"], 7);
    assert_eq!(out["items"][0]["in_use_by"][0]["environment_name"], "production");
    assert!(run.stderr.contains("acme/api (git remote)"), "{}", run.stderr);
    // --app outside any repo.
    let other = Env { home: TempDir::new().unwrap(), cwd: TempDir::new().unwrap(), server: MockServer::start().await };
    let by_flag = env.run_in(other.cwd.path(), &["versions", "--app", "acme/api", "-q", "1.4", "-n", "5"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(by_flag.code, 0, "{}", by_flag.stderr);
    // Nothing names the app: exit 2 saying which flag.
    let none = env.run_in(other.cwd.path(), &["versions", "--no-input"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(none.code, 2, "{}", none.stderr);
    assert!(none.error()["message"].as_str().unwrap().contains("--app"));
    assert!(env.run(&["versions", "-n", "500"]).await.code == 2);
}

#[tokio::test]
async fn versions_of_an_app_without_registry_say_why() {
    let env = with_tag_service(Env::new().await).await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/versions")))
        .respond_with(err(503, "deploy.registry_not_configured"))
        .mount(&env.server)
        .await;
    let run = env.run(&["versions", "--app", "acme/api"]).await;
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert_eq!(run.error()["scope"], "deploy.registry_not_configured");
    assert!(run.error()["hint"].as_str().unwrap().contains("registry"));
}

#[tokio::test]
async fn deploy_a_version_finds_the_service_from_the_repo_project_and_environment() {
    let env = with_tag_service(Env::new().await).await;
    repo_without_commits(&env);
    mount_deploy_version(&env, SVC, "v1.4.0").await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deployments/dep9")))
        .respond_with(ok(json!({"deployment": {"id": "dep9", "status": "live", "phase": "live", "version": "v1.4.0"}})))
        .mount(&env.server)
        .await;
    // D21: no terminal and no environment → it fails naming the flag, sending nothing.
    let missing = env.run(&["deploy", "v1.4.0"]).await;
    assert_eq!(missing.code, 2, "{}", missing.stderr);
    let e = missing.error();
    assert_eq!(e["kind"], "missing_input");
    assert!(e["message"].as_str().unwrap().contains("--environment"), "{e}");
    assert_eq!(e["details"]["candidates"], json!(["production", "dev"]));
    assert!(requests_to(&env, "POST").await.is_empty());
    // The app's only project is used; the environment picks the service.
    let dry = env.run(&["deploy", "v1.4.0", "--environment", "production", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let d = dry.json();
    assert_eq!(d["path"], format!("/organizations/{ORG}/deploy/services/{SVC}/deploy-version"));
    assert_eq!(d["body"], json!({"version": "v1.4.0"}));
    assert_eq!(d["service"]["slug"], "api");
    assert_eq!(d["environment"]["name"], "production");
    assert!(requests_to(&env, "POST").await.is_empty(), "a dry run sends nothing");
    let run = env.run(&["deploy", "v1.4.0", "-p", "tienda", "--environment", "production", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["status"], "live");
    assert_eq!(run.json()["version"], "v1.4.0");
    // FDT_ENVIRONMENT counts as saying it; a branch service gets a warning.
    mount_deploy_version(&env, SVC_DEV, "v1.4.0").await;
    let dev = env.run_with(&["deploy", "v1.4.0"], &[("FDT_TOKEN", TOKEN), ("FDT_ENVIRONMENT", "dev")], None).await;
    assert_eq!(dev.code, 0, "{}", dev.stderr);
    assert_eq!(dev.json()["service_id"], SVC_DEV);
    assert!(dev.stderr.contains("trigger branch"), "{}", dev.stderr);
    // An environment without a service of the app.
    let other = env.run(&["deploy", "v1.4.0", "--environment", "staging"]).await;
    assert_eq!(other.code, 5, "{}", other.stderr);
    // Version names Core would not take never leave fdt.
    let bad = env.run(&["deploy", "-s", "api", "@@@"]).await;
    assert_eq!((bad.code, bad.error()["scope"].as_str()), (2, Some("deploy.invalid_version")), "{}", bad.stderr);
}

#[tokio::test]
async fn deploy_a_version_asks_for_the_project_or_the_service_when_there_are_several() {
    let env = with_tag_service(Env::new().await).await;
    repo_without_commits(&env);
    // The app in two projects.
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "name": "api", "repository": {"full_name": "acme/api"}, "project_ids": [PROJECT, "p2"]}])))
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/projects")))
        .respond_with(ok(json!([{"id": PROJECT, "name": "Tienda"}, {"id": "p2", "name": "Otra"}])))
        .with_priority(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "v1.4.0", "--environment", "production", "--no-input"]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert!(run.error()["message"].as_str().unwrap().contains("--project"));
    assert_eq!(run.error()["details"]["candidates"], json!(["Tienda", "Otra"]));
    // Two services of the app in the environment: listed, never one at random.
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([
            {"id": SVC, "slug": "api", "name": "API", "status": "live", "app_id": "app1", "environment_id": E_PROD, "trigger": "tag"},
            {"id": "s3", "slug": "api-canary", "name": "API canary", "status": "live", "app_id": "app1", "environment_id": E_PROD, "trigger": "tag"},
        ])))
        .with_priority(1)
        .mount(&env.server)
        .await;
    let several = env.run(&["deploy", "v1.4.0", "-p", "tienda", "--environment", "production"]).await;
    assert_eq!(several.code, 2, "{}", several.stderr);
    assert_eq!(several.error()["kind"], "ambiguous");
    assert_eq!(several.error()["details"]["candidates"].as_array().unwrap().len(), 2);
    let wrong_project = env.run(&["deploy", "v1.4.0", "-p", "nope", "--environment", "production"]).await;
    assert_eq!(wrong_project.code, 5, "{}", wrong_project.stderr);
}

#[tokio::test]
async fn deploy_keeps_its_old_usage_and_takes_a_version_with_the_service() {
    let env = with_tag_service(Env::new().await).await;
    mount_deploy_version(&env, SVC, "v1.4.0").await;
    mount_deploy_version(&env, SVC_DEV, "release/1.2").await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC_DEV}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": false, "reason": "image_up_to_date", "deployment": {"id": "dep1", "status": "queued"}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    // The old usage: a branch service deploys its branch.
    let old = env.run(&["deploy", "api-dev"]).await;
    assert_eq!(old.code, 0, "{}", old.stderr);
    assert_eq!(old.json()["reason"], "image_up_to_date");
    // A tag service refuses the branch deploy before sending, saying what to run.
    let tag = env.run(&["deploy", "api"]).await;
    assert_eq!(tag.code, 1, "{}", tag.stderr);
    assert_eq!(tag.error()["scope"], "deploy.trigger_is_tag");
    assert!(tag.error()["message"].as_str().unwrap().contains("fdt deploy -s api <versión>"));
    assert!(env.run(&["deploy", "api", "--dry-run"]).await.code == 1);
    // Service and version: as two arguments, or -s and one.
    let both = env.run(&["deploy", "api", "v1.4.0"]).await;
    assert_eq!((both.code, both.json()["version"].as_str()), (0, Some("v1.4.0")), "{}", both.stderr);
    let flag = env.run(&["deploy", "-s", "api-dev", "release/1.2"]).await;
    assert_eq!(flag.code, 0, "{}", flag.stderr);
    // In a linked repo, the version goes to the linked service.
    write_link(&env, None);
    let linked = env.run(&["deploy", "v1.4.0"]).await;
    assert_eq!((linked.code, linked.json()["service_id"].as_str()), (0, Some(SVC)), "{}", linked.stderr);
    // Misuse.
    assert_eq!(env.run(&["deploy", "api", "v1.4.0", "--rebuild"]).await.code, 2);
    assert_eq!(env.run(&["deploy", "api-dev", "--app", "acme/api"]).await.code, 2);
    assert_eq!(env.run(&["deploy", "-s", "api", "api", "v1"]).await.code, 2);
}

#[tokio::test]
async fn a_service_called_like_a_version_still_deploys_its_branch() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "v2-acme", "name": "v2", "status": "live", "app_id": "app1", "trigger": "branch", "latest_deployment": null}])))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"dispatched": true, "reason": "new_commits", "deployment": null}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "v2-acme"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
}

#[tokio::test]
async fn deploy_version_errors_say_what_to_run() {
    let env = with_tag_service(Env::new().await).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deploy-version")))
        .respond_with(err(404, "deploy.version_not_found"))
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "-s", "api", "v9.9.9"]).await;
    assert_eq!(run.code, 5, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["scope"], "deploy.version_not_found");
    assert!(e["hint"].as_str().unwrap().contains("fdt versions") && e["hint"].as_str().unwrap().contains("fdt create-version"));
}

#[tokio::test]
async fn service_create_and_update_send_the_trigger() {
    let env = with_tag_service(Env::new().await).await;
    let dry = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api-rel", "--trigger", "tag", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(dry.json()["body"]["trigger"], "tag");
    assert!(dry.stderr.contains("fdt create-version"), "{}", dry.stderr);
    let build = env.run(&["service", "create", "--repo", "acme/api", "--environment", "dev", "--name", "api-rel", "--trigger", "tag", "--first-deploy", "build"]).await;
    assert_eq!((build.code, build.error()["scope"].as_str()), (2, Some("deploy.invalid_first_deploy")), "{}", build.stderr);
    Mock::given(method("PATCH"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC_DEV}")))
        .and(body_json(json!({"trigger": "tag"})))
        .respond_with(ok(json!({"id": SVC_DEV, "slug": "api-dev", "trigger": "tag", "current_version": null,
            "workflow": {"mode": "commit", "status": "committed", "commit_sha": "abcdef1234", "pull_request_url": null, "error": null}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let update = env.run(&["service", "update", "api-dev", "--trigger", "tag"]).await;
    assert_eq!(update.code, 0, "{}", update.stderr);
    assert_eq!(update.json()["trigger"], "tag");
    assert!(update.stderr.contains("git pull") && update.stderr.contains("abcdef1"), "{}", update.stderr);
    Mock::given(method("PATCH"))
        .respond_with(err(400, "deploy.invalid_trigger"))
        .with_priority(1)
        .mount(&env.server)
        .await;
    let invalid = env.run(&["service", "update", "api-dev", "--trigger", "branch"]).await;
    assert_eq!(invalid.error()["hint"], "--trigger branch o --trigger tag");
}

// ---------------------------------------------------------------- create-version

fn remote_tag(env: &Env, bare: &TempDir, tag: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["--git-dir", &bare.path().display().to_string(), "rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}^{{commit}}")])
        .env("HOME", env.home.path())
        .output()
        .unwrap();
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[tokio::test]
async fn create_version_tags_head_pushes_only_the_tag_and_never_deploys() {
    let env = with_tag_service(Env::new().await).await;
    let bare = pushed_repo(&env, Some(WORKFLOW_WITH_TAGS));
    let head = git(&env, env.cwd.path(), &["rev-parse", "HEAD"]);
    // Dry run: every check, nothing created.
    let dry = env.run(&["create-version", "v1.4.0", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let d = dry.json();
    assert_eq!((d["commit"].as_str(), d["would"]["create_tag"].as_bool(), d["would"]["push"].as_bool()), (Some(head.as_str()), Some(true), Some(true)));
    assert_eq!(d["app"]["repository"], "acme/api");
    assert_eq!(d["tag_services"][0]["slug"], "api");
    assert_eq!(d["warnings"], json!([]));
    assert!(git(&env, env.cwd.path(), &["tag", "--list"]).is_empty() && remote_tag(&env, &bare, "v1.4.0").is_none());
    // The real one: an annotated tag on HEAD, on the remote.
    let run = env.run(&["create-version", "v1.4.0"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!((out["created"].as_bool(), out["pushed"].as_bool()), (Some(true), Some(true)));
    assert_eq!(remote_tag(&env, &bare, "v1.4.0").as_deref(), Some(head.as_str()));
    assert_eq!(git(&env, env.cwd.path(), &["cat-file", "-t", "v1.4.0"]), "tag", "annotated");
    assert!(run.stderr.contains("fdt deploy -s api v1.4.0"), "{}", run.stderr);
    assert!(requests_to(&env, "POST").await.is_empty(), "creating a version deploys nothing");
    // Again: it exists; --if-not-exists takes it (same commit) and does nothing.
    let again = env.run(&["create-version", "v1.4.0"]).await;
    assert_eq!((again.code, again.error()["scope"].as_str()), (1, Some("fdt.version_exists")), "{}", again.stderr);
    let same = env.run(&["create-version", "v1.4.0", "--if-not-exists"]).await;
    assert_eq!(same.code, 0, "{}", same.stderr);
    assert_eq!((same.json()["created"].as_bool(), same.json()["pushed"].as_bool()), (Some(false), Some(false)));
    // A name Core would sanitize is shown as the registry will have it.
    let slash = env.run(&["create-version", "release/1.2", "--dry-run"]).await;
    assert_eq!(slash.json()["image_version"], "release-1.2");
}

#[tokio::test]
async fn create_version_refuses_dirty_trees_unpushed_commits_and_bad_names() {
    let env = with_tag_service(Env::new().await).await;
    let bare = pushed_repo(&env, Some(WORKFLOW_WITH_TAGS));
    let dir = env.cwd.path();
    // Not a repo, a bad name.
    let outside = TempDir::new().unwrap();
    let no_repo = env.run_in(outside.path(), &["create-version", "v1"], &[("FDT_TOKEN", TOKEN)], None).await;
    assert_eq!(no_repo.code, 2, "{}", no_repo.stderr);
    assert_eq!(env.run(&["create-version", "v1 beta"]).await.code, 2);
    // Changes not committed.
    std::fs::write(dir.join("app.txt"), "v2\n").unwrap();
    let dirty = env.run(&["create-version", "v1.5.0"]).await;
    assert_eq!((dirty.code, dirty.error()["scope"].as_str()), (1, Some("fdt.dirty_worktree")), "{}", dirty.stderr);
    assert_eq!(dirty.error()["details"]["changes"].as_array().unwrap().len(), 1);
    let allowed = env.run(&["create-version", "v1.5.0", "--allow-dirty", "--dry-run"]).await;
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    assert!(allowed.json()["warnings"][0].as_str().unwrap().contains("sin commitear"));
    // A commit the remote does not have.
    git(&env, dir, &["commit", "--quiet", "-am", "second"]);
    let unpushed = env.run(&["create-version", "v1.5.0"]).await;
    assert_eq!((unpushed.code, unpushed.error()["scope"].as_str()), (1, Some("fdt.commit_not_pushed")), "{}", unpushed.stderr);
    assert!(unpushed.error()["hint"].as_str().unwrap().contains("git push origin"));
    // --ref names a pushed one: the tag goes there.
    let pushed = git(&env, dir, &["rev-parse", "origin/main"]);
    let by_ref = env.run(&["create-version", "v1.5.0", "--ref", "origin/main"]).await;
    assert_eq!(by_ref.code, 0, "{}", by_ref.stderr);
    assert_eq!(remote_tag(&env, &bare, "v1.5.0").as_deref(), Some(pushed.as_str()));
    // The same name on another commit: never, even with --if-not-exists.
    git(&env, dir, &["push", "--quiet", "origin", "main"]);
    let moved = env.run(&["create-version", "v1.5.0", "--if-not-exists"]).await;
    assert_eq!(moved.code, 1, "{}", moved.stderr);
    assert!(moved.error()["message"].as_str().unwrap().contains("No apunta al commit pedido"));
    let missing_remote = env.run(&["create-version", "v1.6.0", "--remote", "upstream"]).await;
    assert_eq!(missing_remote.code, 2, "{}", missing_remote.stderr);
}

#[tokio::test]
async fn create_version_warns_when_nothing_will_build_the_image_and_wait_refuses() {
    let env = with_environments(Env::new().await, true).await; // services without trigger tag
    let bare = pushed_repo(&env, Some("on:\n  push:\n    branches: [\"main\"]\n"));
    let dry = env.run(&["create-version", "v2.0.0", "--dry-run"]).await;
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let warnings = dry.json()["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert!(warnings.iter().any(|w| w.contains("no escucha tags")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("ningún servicio con trigger tag")), "{warnings:?}");
    let wait = env.run(&["create-version", "v2.0.0", "--wait"]).await;
    assert_eq!((wait.code, wait.error()["scope"].as_str()), (1, Some("fdt.version_not_buildable")), "{}", wait.stderr);
    assert!(remote_tag(&env, &bare, "v2.0.0").is_none(), "nothing was pushed");
    assert!(git(&env, env.cwd.path(), &["tag", "--list"]).is_empty());
    // Without a session it still works on git, saying it could not check.
    let anonymous = env.run_with(&["create-version", "v2.0.0", "--dry-run"], &[], None).await;
    assert_eq!(anonymous.code, 0, "{}", anonymous.stderr);
    assert!(anonymous.json()["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("No pude comprobar")));
}

#[tokio::test]
async fn create_version_wait_follows_the_image_until_it_is_in_the_registry() {
    let env = with_tag_service(Env::new().await).await;
    let _bare = pushed_repo(&env, Some(WORKFLOW_WITH_TAGS));
    let versions = format!("/organizations/{ORG}/apps/app1/deploy/versions");
    Mock::given(method("GET"))
        .and(path(&versions))
        .and(query_param("q", "release-2.0"))
        .respond_with(ok(json!({"items": [], "total": 0})))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(&versions))
        .and(query_param("q", "release-2.0"))
        .respond_with(ok(json!({"items": [version_item("release-2.0.1"), version_item("release-2.0")], "total": 2})))
        .with_priority(2)
        .mount(&env.server)
        .await;
    let run = env.run(&["create-version", "release/2.0", "--wait"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["image"]["version"], "release-2.0");
    // The image never arrives: exit 8, the tag stays pushed.
    Mock::given(method("GET"))
        .and(path(&versions))
        .and(query_param("q", "v3.0.0"))
        .respond_with(ok(json!({"items": [], "total": 0})))
        .mount(&env.server)
        .await;
    let late = env.run(&["create-version", "v3.0.0", "--wait", "--timeout", "1s"]).await;
    assert_eq!(late.code, 8, "{}", late.stderr);
    assert_eq!(late.error()["kind"], "timeout");
}

// ---------------------------------------------------------------- org concurrency queue, protection tags

/// The org's deploy limits: 2 deploys in progress out of 2, 1 waiting.
async fn mount_deploy_limits(env: &Env) {
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/limits")))
        .respond_with(ok(json!({"plan_slug": "free",
            "concurrent_deploys": {"limit_key": "max_concurrent_deploys", "used": 2, "limit": 2},
            "queued_deploys": 1, "image_retention": 3})))
        .mount(&env.server)
        .await;
}

const QUEUED: &str = "En cola: tu organización ya tiene 2 deploys en curso (máximo de tu plan). Empieza en cuanto termine uno.";

#[tokio::test]
async fn deploy_wait_keeps_waiting_while_the_org_limit_holds_the_deployment() {
    let env = Env::new().await.with_org().await.with_service().await;
    mount_deploy_limits(&env).await;
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET")).and(path(format!("{base}/deployments"))).respond_with(ok(json!([]))).mount(&env.server).await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/deploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true, "status_code": 202,
            "data": {"dispatched": false, "reason": "image_up_to_date",
                "deployment": {"id": "dep1", "status": "queued", "waiting_reason": "org_concurrency_limit"}}})))
        .mount(&env.server)
        .await;
    // Held twice, then sent to the deployer (waiting_reason null) and live.
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep1")))
        .respond_with(ok(json!({"deployment": {"id": "dep1", "status": "queued", "waiting_reason": "org_concurrency_limit"}})))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep1")))
        .respond_with(ok(json!({"deployment": {"id": "dep1", "status": "deploying", "phase": "pulling", "waiting_reason": null}})))
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep1")))
        .respond_with(ok(json!({"deployment": {"id": "dep1", "status": "live", "phase": "live", "waiting_reason": null}})))
        .with_priority(3)
        .mount(&env.server)
        .await;
    let run = env.run(&["deploy", "api", "--wait", "--json"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["deployment"]["status"], "live");
    assert!(run.json()["deployment"].as_object().unwrap().contains_key("waiting_reason"));
    // Said once while it stays held, and then the deploy goes on.
    assert_eq!(run.stderr.matches(QUEUED).count(), 1, "{}", run.stderr);
    assert!(run.stderr.contains("deploying (pulling)"), "{}", run.stderr);

    // Without --wait: the JSON keeps waiting_reason as Core sent it, and stderr says why.
    let no_wait = env.run(&["deploy", "api", "--json"]).await;
    assert_eq!(no_wait.code, 0, "{}", no_wait.stderr);
    assert_eq!(no_wait.json()["deployment"]["waiting_reason"], "org_concurrency_limit");
    assert!(no_wait.stderr.contains(QUEUED), "{}", no_wait.stderr);
}

#[tokio::test]
async fn timeout_counts_while_the_deployment_waits_in_the_queue() {
    let env = Env::new().await.with_org().await.with_service().await;
    // No …/deploy/limits (an older gateway): the message says it without a number.
    let base = format!("/organizations/{ORG}/deploy/services/{SVC}");
    Mock::given(method("GET")).and(path(format!("{base}/deployments"))).respond_with(ok(json!([]))).mount(&env.server).await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/redeploy")))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"success": true,
            "data": {"id": "dep5", "status": "queued", "waiting_reason": "org_concurrency_limit"}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/deployments/dep5")))
        .respond_with(ok(json!({"deployment": {"id": "dep5", "status": "queued", "waiting_reason": "org_concurrency_limit"}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["redeploy", "api", "--wait", "--timeout", "1s"]).await;
    assert_eq!(run.code, 8, "{}", run.stderr);
    assert!(run.stderr.contains("En cola: tu organización ya tiene en curso tantos deploys como permite tu plan"), "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["kind"], "timeout");
    assert!(e["message"].as_str().unwrap().contains("sigue en cola"), "{e}");
    assert_eq!(e["details"]["deployment"]["waiting_reason"], "org_concurrency_limit");
}

#[tokio::test]
async fn deploys_and_services_pass_waiting_reason_through() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ok(json!([{"id": SVC, "slug": "api", "name": "API", "status": "deploying", "app_id": "app1",
            "latest_deployment": {"id": "dep1", "status": "queued", "waiting_reason": "org_concurrency_limit"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deployments")))
        .respond_with(ok(json!([{"id": "dep1", "status": "queued", "waiting_reason": "org_concurrency_limit"}])))
        .mount(&env.server)
        .await;
    let list = env.run(&["deploys", "api"]).await;
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.json()[0]["waiting_reason"], "org_concurrency_limit");
    let services = env.run(&["service", "list"]).await;
    assert_eq!(services.json()[0]["latest_deployment"]["waiting_reason"], "org_concurrency_limit");
}

#[tokio::test]
async fn org_usage_adds_the_deploy_queue_and_image_retention_when_core_has_them() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(json!({"plan_slug": "free", "deploy": {
            "concurrent_deploys": {"limit_key": "max_concurrent_deploys", "used": 2, "limit": 2}}})))
        .mount(&env.server)
        .await;
    // An older Core: no …/deploy/limits, and the usage stays as Core sent it.
    let old = env.run(&["org", "usage"]).await;
    assert_eq!(old.code, 0, "{}", old.stderr);
    assert!(old.json().get("deploy_limits").is_none(), "{}", old.stdout);
    assert_eq!(old.json()["deploy"]["concurrent_deploys"]["used"], 2);
    mount_deploy_limits(&env).await;
    let run = env.run(&["org", "usage"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["deploy_limits"], json!({"queued_deploys": 1, "image_retention": 3}));
}

fn addons_usage() -> Value {
    json!({"plan_slug": "starter", "deploy": {"services": {"limit_key": "max_deploy_services", "used": 3, "limit": 4}},
        "deploy_addons": {
            "covered": true,
            "plan": {"services": {"limit_key": "max_deploy_services", "used": 2, "limit": 3},
                "databases": {"limit_key": "max_deploy_databases", "used": 0, "limit": 1}},
            "services": {"total": 2, "used": 1, "free": 1, "unpaid": 0, "by_size": [{
                "code": "svc_s", "memory_mb": 512, "cpu_millis": 500, "storage_mb": 0,
                "total": 2, "used": 1, "free": 1, "unpaid": 0,
                "units": [
                    {"id": "adu_a", "status": "active", "purchased_at": "2026-12-01T10:00:00Z", "ends_at": null, "usable": true,
                     "held_by": {"kind": "service", "id": SVC, "name": "api"}},
                    {"id": "adu_b", "status": "canceling", "purchased_at": "2026-12-02T10:00:00Z", "ends_at": "2027-12-01T10:00:00Z", "usable": true,
                     "held_by": null}]}]},
            "databases": {"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []}}})
}

#[tokio::test]
async fn addons_list_shows_the_units_and_what_holds_each() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(addons_usage()))
        .mount(&env.server)
        .await;
    let run = env.run(&["addons", "list"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["reported"], true);
    assert_eq!(out["covered"], true);
    assert_eq!(out["plan"]["services"]["limit"], 3);
    let units = out["units"].as_array().unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(units[0]["id"], "adu_a");
    assert_eq!(units[0]["code"], "svc_s");
    assert_eq!(units[0]["held_by"]["name"], "api");
    assert_eq!(units[1]["status"], "canceling");
    assert_eq!(units[1]["ends_at"], "2027-12-01T10:00:00Z");
    assert!(units[1]["held_by"].is_null());
    // Only reads: nothing but GETs reaches Core.
    let requests = env.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method.as_str() == "GET"));
}

#[tokio::test]
async fn addons_list_says_when_core_does_not_report_extras() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(json!({"plan_slug": "free", "deploy": {}})))
        .mount(&env.server)
        .await;
    let run = env.run(&["addons", "list"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json(), json!({"reported": false, "units": []}));
}

#[tokio::test]
async fn addons_list_maps_token_errors_to_exit_4() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(err(403, "cli.token_scope"))
        .mount(&env.server)
        .await;
    let run = env.run(&["addons", "list"]).await;
    assert_eq!(run.code, 4, "{}", run.stderr);
    assert_eq!(run.error()["scope"], "cli.token_scope");
}

#[tokio::test]
async fn org_usage_json_keeps_deploy_addons_as_core_sent_them() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(addons_usage()))
        .mount(&env.server)
        .await;
    let run = env.run(&["org", "usage"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["deploy_addons"]["services"]["total"], 2);
}

#[tokio::test]
async fn protection_tags_are_never_versions() {
    let env = with_tag_service(Env::new().await).await;
    let keep = format!("fd-keep-{}", "ab".repeat(32));
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/versions")))
        .respond_with(ok(json!({"items": [version_item("v1.4.0"), version_item(&keep), version_item("v1.3.0")], "total": 3})))
        .mount(&env.server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/services/{SVC}/deploy-version")))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&env.server)
        .await;
    let run = env.run(&["versions", "--app", "acme/api"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    let shown: Vec<&str> = out["items"].as_array().unwrap().iter().map(|i| i["version"].as_str().unwrap()).collect();
    assert_eq!(shown, ["v1.4.0", "v1.3.0"]);
    assert_eq!(out["total"], 2);
    // Never deployed as a version (exit 2 before sending anything)…
    let deploy = env.run(&["deploy", "-s", "api", &keep]).await;
    assert_eq!(deploy.code, 2, "{}", deploy.stderr);
    assert_eq!(deploy.error()["scope"], "deploy.invalid_version");
    assert!(deploy.error()["message"].as_str().unwrap().contains("fd-keep-"));
    // …nor created as one.
    repo_without_commits(&env);
    let create = env.run(&["create-version", &keep, "--dry-run"]).await;
    assert_eq!(create.code, 2, "{}", create.stderr);
    assert!(create.error()["message"].as_str().unwrap().contains("fd-keep-"));
}

// ---------------------------------------------------------------- sizes

/// `GET …/deploy/limits` of a Free org: one included service of up to 256 MB
/// (`services_used` of 1), one included database, a free svc_s unit.
fn size_limits(services_used: i64, databases_used: i64) -> Value {
    json!({"plan_slug": "free", "service_memory_mb_max": 512, "service_memory_mb_options": [256, 512],
        "database_plan": {"memory_mb": 256, "storage_mb": 1024},
        "addons": {"covered": true,
            "plan": {"services": {"used": services_used, "limit": 1}, "services_memory_mb": {"used": services_used * 256, "limit": 256},
                "service_memory_mb_max": 256, "databases": {"used": databases_used, "limit": 1}},
            "services": {"total": 1, "used": 0, "free": 1, "unpaid": 0, "by_size": [{"code": "svc_s", "memory_mb": 512,
                "total": 1, "used": 0, "free": 1, "unpaid": 0,
                "units": [{"id": "adu_free", "status": "active", "usable": true, "held_by": null}]}]},
            "databases": {"total": 0, "used": 0, "free": 0, "unpaid": 0, "by_size": []}}})
}

/// Payments' catalog as Core's proxy relays it (cents).
fn addons_catalog() -> Value {
    let price = |cents: i64| json!({"unit_amount": cents, "currency": "usd"});
    json!([
        {"code": "svc_xs", "kind": "service", "memory_mb": 256, "cpu_millis": 250, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(100), "year": price(1200)}},
        {"code": "svc_s", "kind": "service", "memory_mb": 512, "cpu_millis": 500, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(200), "year": price(2400)}},
        {"code": "svc_m", "kind": "service", "memory_mb": 1024, "cpu_millis": 1000, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(400), "year": price(4800)}},
        {"code": "db_xs", "kind": "database", "memory_mb": 256, "storage_mb": 1024, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(100), "year": price(1200)}},
        {"code": "db_s", "kind": "database", "memory_mb": 512, "storage_mb": 5120, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(300), "year": price(3600)}},
        {"code": "db_m", "kind": "database", "memory_mb": 1024, "storage_mb": 10240, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(500), "year": price(6000)}},
        {"code": "db_l", "kind": "database", "memory_mb": 1024, "storage_mb": 20480, "sold_in": ["free", "starter", "pro"], "prices": {"month": price(800), "year": price(9600)}},
    ])
}

async fn mount_sizes(env: &Env, limits: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/limits")))
        .respond_with(ok(limits))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/addons/catalog")))
        .respond_with(ok(addons_catalog()))
        .mount(&env.server)
        .await;
}

async fn env_for_service_create() -> Env {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/apps")))
        .respond_with(ok(json!([{"id": "app1", "slug": "web", "repository": {"full_name": "acme/web"}}])))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/services")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true, "data": [],
            "meta": {"limits": {"service_memory_mb_options": [256, 512]}}})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/subdomain")))
        .respond_with(ok(json!({"suffix": "acme", "domain": "foundathyon.dev"})))
        .mount(&env.server)
        .await;
    env
}

#[tokio::test]
async fn service_create_says_the_size_is_included_before_creating() {
    let env = env_for_service_create().await;
    mount_sizes(&env, size_limits(0, 0)).await;
    let run = env.run(&["service", "create", "web", "--repo", "acme/web", "--size", "xs", "--dry-run"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let plan = run.json();
    assert_eq!(plan["body"]["memory_mb"], 256);
    assert_eq!(plan["size"]["status"], "included");
    assert_eq!(plan["size"]["code"], "svc_xs");
    assert!(run.stderr.contains("Servicio XS (256 MB): incluido en tu plan."), "{}", run.stderr);
    // Included: no price was needed, the catalog is not read.
    let requests = env.server.received_requests().await.unwrap();
    assert!(!requests.iter().any(|r| r.url.path().ends_with("/addons/catalog")));
}

#[tokio::test]
async fn service_create_uses_a_free_paid_extra_of_the_size() {
    let env = env_for_service_create().await;
    mount_sizes(&env, size_limits(1, 0)).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/apps/app1/deploy/configure")))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"success": true, "status_code": 201, "data": {
            "service": {"id": SVC, "slug": "web-acme", "url": "https://web-acme.foundathyon.dev", "app_id": "app1", "memory_mb": 512},
            "workflow": {"mode": "commit", "status": "committed", "commit_sha": "abcdef0123"}}})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["service", "create", "web", "--repo", "acme/web", "--size", "s"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let out = run.json();
    assert_eq!(out["size"]["status"], "prepaid");
    assert_eq!(out["size"]["free_units"], 1);
    assert!(run.stderr.contains("usa un extra ya pagado (svc_s, 1 libre)"), "{}", run.stderr);
    let req = env.server.received_requests().await.unwrap().into_iter().find(|r| r.method.as_str() == "POST").unwrap();
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(body["memory_mb"], 512);
}

#[tokio::test]
async fn service_create_without_room_names_the_extra_and_its_price_and_sends_nothing() {
    let env = env_for_service_create().await;
    mount_sizes(&env, size_limits(1, 0)).await;
    let run = env.run(&["service", "create", "web", "--repo", "acme/web", "--size", "xs"]).await;
    assert_eq!(run.code, 6, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["kind"], "quota");
    assert_eq!(e["scope"], "quota.deploy.services");
    assert_eq!(e["details"]["suggested_addon_code"], "svc_xs");
    assert_eq!(e["details"]["size"]["status"], "needs_addon");
    // Free pays extras a year ahead.
    assert_eq!(e["details"]["size"]["price"], json!({"amount": 1200, "currency": "usd", "interval": "year", "text": "$12/año"}));
    assert!(e["hint"].as_str().unwrap().contains("Plan y facturación"), "{e}");
    assert!(run.stderr.contains("no hay cupo: necesitas un extra XS (svc_xs, $12/año)"), "{}", run.stderr);
    let requests = env.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method.as_str() == "GET"), "fdt never buys nor creates");
}

#[tokio::test]
async fn service_create_refuses_size_and_memory_that_disagree() {
    let env = Env::new().await;
    // No mocks: nothing may reach the API.
    let run = env.run(&["service", "create", "web", "--repo", "acme/web", "--size", "s", "--memory", "256"]).await;
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert!(run.error()["message"].as_str().unwrap().contains("no coinciden"));
    let bad = env.run(&["service", "create", "web", "--repo", "acme/web", "--size", "xl"]).await;
    assert_eq!(bad.code, 2, "{}", bad.stderr);
}

async fn env_for_db_create(limits: Value) -> Env {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [], "engines": ["postgres"], "used": 0, "limit": 1, "limits": limits})))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/addons/catalog")))
        .respond_with(ok(addons_catalog()))
        .mount(&env.server)
        .await;
    env
}

#[tokio::test]
async fn db_create_with_room_is_the_plan_database_and_sends_no_addon_code() {
    let env = env_for_db_create(size_limits(0, 0)).await;
    let run = env.run(&["db", "create", "cache", "--size", "xs", "--dry-run"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let plan = run.json();
    assert!(plan["body"].get("addon_code").is_none(), "{}", run.stdout);
    assert_eq!(plan["size"]["status"], "included");
    assert!(run.stderr.contains("Base XS (256 MB · 1 GB de disco): incluido en tu plan."), "{}", run.stderr);
}

#[tokio::test]
async fn db_create_with_another_size_asks_for_that_extra_and_refuses_without_one() {
    let env = env_for_db_create(size_limits(0, 0)).await;
    let run = env.run(&["db", "create", "cache", "--size", "m"]).await;
    assert_eq!(run.code, 6, "{}", run.stderr);
    let e = run.error();
    assert_eq!(e["scope"], "quota.deploy.databases");
    assert_eq!(e["details"]["size"]["addon_code"], "db_m");
    assert_eq!(e["details"]["size"]["price"]["text"], "$60/año");
    assert!(run.stderr.contains("no hay cupo: necesitas un extra M (db_m, $60/año)"), "{}", run.stderr);
    let requests = env.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method.as_str() == "GET"), "fdt never buys nor creates");
}

#[tokio::test]
async fn db_create_sends_the_addon_code_of_a_free_paid_extra() {
    let mut limits = size_limits(0, 1);
    limits["addons"]["databases"] = json!({"total": 1, "used": 0, "free": 1, "unpaid": 0, "by_size": [{"code": "db_s",
        "units": [{"id": "adu_db", "status": "active", "usable": true, "held_by": null}]}]});
    let env = env_for_db_create(limits).await;
    Mock::given(method("POST"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .and(body_json(json!({"engine": "postgres", "name": "cache", "addon_code": "db_s"})))
        .respond_with(ok(json!({"id": DB, "name": "cache", "status": "provisioning"})))
        .expect(1)
        .mount(&env.server)
        .await;
    let run = env.run(&["db", "create", "cache", "--size", "s"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.json()["size"]["status"], "prepaid");
    assert!(run.stderr.contains("usa un extra ya pagado (db_s, 1 libre)"), "{}", run.stderr);
}

#[tokio::test]
async fn db_create_with_a_core_without_extras_keeps_the_plan_size_only() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/deploy/databases")))
        .respond_with(ok(json!({"databases": [], "engines": ["postgres"]})))
        .mount(&env.server)
        .await;
    let plain = env.run(&["db", "create", "cache", "--size", "xs", "--dry-run"]).await;
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert!(plain.json()["size"].is_null());
    let bigger = env.run(&["db", "create", "cache", "--size", "l", "--dry-run"]).await;
    assert_eq!(bigger.code, 2, "{}", bigger.stderr);
}

#[tokio::test]
async fn addons_list_shows_each_size_and_what_it_would_cost_now() {
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(addons_usage()))
        .mount(&env.server)
        .await;
    mount_sizes(&env, size_limits(1, 0)).await;
    let run = env.run(&["addons", "list"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    let sizes = run.json()["sizes"].as_array().unwrap().clone();
    let status = |code: &str| sizes.iter().find(|s| s["code"] == code).unwrap()["status"].as_str().unwrap().to_owned();
    assert_eq!(sizes.len(), 7);
    assert_eq!(status("svc_xs"), "needs_addon");
    assert_eq!(status("svc_s"), "prepaid");
    assert_eq!(status("db_xs"), "included");
    assert_eq!(status("db_l"), "needs_addon");
    assert_eq!(sizes.iter().find(|s| s["code"] == "db_l").unwrap()["price"]["text"], "$96/año");
    // Without Core's split there is nothing to say about sizes.
    let env = Env::new().await.with_org().await;
    Mock::given(method("GET"))
        .and(path(format!("/organizations/{ORG}/usage")))
        .respond_with(ok(addons_usage()))
        .mount(&env.server)
        .await;
    let old = env.run(&["addons", "list"]).await;
    assert_eq!(old.code, 0, "{}", old.stderr);
    assert_eq!(old.json()["sizes"], json!([]));
}
