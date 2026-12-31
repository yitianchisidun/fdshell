use super::*;
use serde_json::json;
use zeroize::Zeroizing;
pub(super) const SECRET: &str = "\u{24}{FDSHELL_PASSWORD:?FDSHELL_PASSWORD}";
pub(super) const RESTART: [&str; 4] = ["no", "unless-stopped", "on-failure", "always"];
pub(super) const POLICIES: [&str; 3] = ["missing", "never", "always"];
pub(super) const INVALID: &str = "请检查项目名、镜像、端口和挂载路径。";
pub(super) fn project(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}
fn port(n: &str) -> bool {
    n.parse::<u16>().is_ok_and(|n| n > 0)
}
#[derive(Clone, Default)]
pub(super) struct Spec {
    pub image: String,
    pub name: String,
    pub driver: &'static str,
    pub host: String,
    pub port: String,
    pub extra: String,
    pub user: String,
    pub db: String,
    pub secret: Zeroizing<String>,
    pub password_var: &'static str,
    pub mount: String,
    pub volume: String,
    pub env: Zeroizing<String>,
    pub args: String,
    pub restart: usize,
    pub cpu: String,
    pub ram: String,
    pub network: String,
    pub needs_path: bool,
}
impl Spec {
    pub fn new(image: &str) -> Self {
        let base = image.split('@').next().unwrap_or_default();
        let leaf = base.rsplit('/').next().unwrap_or_default();
        let (short, tag) = leaf.split_once(':').unwrap_or((leaf, ""));
        let id = short.to_ascii_lowercase().replace('.', "-");
        let official = base.split_once(':').map_or(base, |(s, _)| s);
        let path = official.strip_prefix("docker.io/").unwrap_or(official);
        let path = path.strip_prefix("library/").unwrap_or(path);
        let mut s = Self {
            image: image.into(),
            name: id
                .chars()
                .filter(|b| b.is_ascii_alphanumeric() || *b == '-' || *b == '_')
                .take(52)
                .collect(),
            restart: 1,
            ..Default::default()
        };
        let (driver, port, mount, var, user) = match path {
            "mysql" => (
                "mysql",
                "3306",
                "/var/lib/mysql",
                "MYSQL_ROOT_PASSWORD",
                "root",
            ),
            "mariadb" => (
                "mysql",
                "3306",
                "/var/lib/mysql",
                "MARIADB_ROOT_PASSWORD",
                "root",
            ),
            "postgres" => {
                let major = tag
                    .split(['.', '-'])
                    .next()
                    .and_then(|n| n.parse::<u16>().ok());
                s.needs_path = major.is_none();
                (
                    "postgres",
                    "5432",
                    match major {
                        Some(18..) => "/var/lib/postgresql",
                        Some(_) => "/var/lib/postgresql/data",
                        None => "",
                    },
                    "POSTGRES_PASSWORD",
                    "postgres",
                )
            }
            "redis" | "valkey/valkey" => ("redis", "6379", "/data", "", "default"),
            "rabbitmq" => {
                if tag.contains("management") {
                    s.extra = "15672:15672".into();
                }
                (
                    "rabbitmq",
                    "5672",
                    "/var/lib/rabbitmq",
                    "RABBITMQ_DEFAULT_PASS",
                    "admin",
                )
            }
            "nginx" | "httpd" | "caddy" => ("", "80", "", "", ""),
            "emqx/emqx" => ("mqtt", "1883", "/opt/emqx/data", "", ""),
            "eclipse-mosquitto" => ("mqtt", "1883", "/mosquitto/data", "", ""),
            "apache/kafka" => ("kafka", "9092", "", "", ""),
            "apache/rocketmq" => {
                s.args = "sh mqnamesrv".into();
                ("rocketmq", "9876", "", "", "")
            }
            "mongo" => (
                "",
                "27017",
                "/data/db",
                "MONGO_INITDB_ROOT_PASSWORD",
                "admin",
            ),
            "grafana/grafana" => (
                "",
                "3000",
                "/var/lib/grafana",
                "GF_SECURITY_ADMIN_PASSWORD",
                "admin",
            ),
            "prom/prometheus" => ("", "9090", "/prometheus", "", ""),
            "registry" => ("", "5000", "/var/lib/registry", "", ""),
            "gitea/gitea" => ("", "3000", "/data", "", ""),
            "ollama/ollama" => ("", "11434", "/root/.ollama", "", ""),
            "minio/minio" => {
                s.args = "server /data".into();
                ("", "9000", "/data", "MINIO_ROOT_PASSWORD", "admin")
            }
            _ => ("", "", "", "", ""),
        };
        s.driver = driver;
        s.port = port.into();
        s.host = if port == "80" { "8080" } else { port }.into();
        s.mount = mount.into();
        if !mount.is_empty() || s.needs_path {
            s.volume = "data".into();
        }
        s.password_var = var;
        s.user = user.into();
        s
    }
    pub fn render(&self) -> Result<String, &'static str> {
        let image = &self.image;
        let template = Self::new(image);
        if template.driver != self.driver
            || template.password_var != self.password_var
            || template.needs_path != self.needs_path
        {
            return Err("请先套用镜像默认配置");
        }
        if !project(&self.name)
            || image.is_empty()
            || !image
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/@-".contains(&b))
        {
            return Err(INVALID);
        }
        let mut service = json!({"image":image,"restart":RESTART[self.restart],"security_opt":["no-new-privileges=true"]});
        let mut ports = vec![];
        let main = format!("{}:{}", self.host, self.port);
        let mut seen = std::collections::BTreeSet::new();
        for pair in std::iter::once(main.as_str())
            .filter(|s| *s != ":")
            .chain(self.extra.lines().map(str::trim).filter(|s| !s.is_empty()))
        {
            let (h, p) = pair.split_once(':').ok_or(INVALID)?;
            if !port(h) || !port(p) || !seen.insert(h.parse::<u16>().ok()) {
                return Err(INVALID);
            }
            ports.push(format!("127.0.0.1:{h}:{p}"));
        }
        if !ports.is_empty() {
            service["ports"] = json!(ports);
        }
        let mut vars = std::collections::BTreeMap::<String, String>::new();
        for line in self.env.lines().filter(|line| !line.trim().is_empty()) {
            let (k, v) = line
                .split_once('=')
                .ok_or("环境变量需要逐行填写 KEY=value")?;
            if k.is_empty()
                || k.starts_with(|c: char| c.is_ascii_digit())
                || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || vars.insert(k.into(), v.replace('$', "$$")).is_some()
            {
                return Err("环境变量需要逐行填写 KEY=value");
            }
        }
        for (key, v) in match self.password_var {
            "POSTGRES_PASSWORD" => vec![("POSTGRES_USER", &self.user), ("POSTGRES_DB", &self.db)],
            "MYSQL_ROOT_PASSWORD" => vec![("MYSQL_DATABASE", &self.db)],
            "MARIADB_ROOT_PASSWORD" => vec![("MARIADB_DATABASE", &self.db)],
            "RABBITMQ_DEFAULT_PASS" => vec![("RABBITMQ_DEFAULT_USER", &self.user)],
            "MONGO_INITDB_ROOT_PASSWORD" => vec![("MONGO_INITDB_ROOT_USERNAME", &self.user)],
            "MINIO_ROOT_PASSWORD" => vec![("MINIO_ROOT_USER", &self.user)],
            _ => vec![],
        } {
            if !v.is_empty() && vars.insert(key.into(), v.replace('$', "$$")).is_some() {
                return Err(INVALID);
            }
        }
        if !self.password_var.is_empty()
            && vars
                .insert(self.password_var.into(), SECRET.into())
                .is_some()
        {
            return Err(INVALID);
        }
        if !vars.is_empty() {
            service["environment"] = json!(vars);
        }
        if !self.args.trim().is_empty() {
            let args = super::super::diagnostics::argv(&self.args).ok_or(INVALID)?;
            service["command"] =
                serde_json::from_str(&args.replace('$', "$$")).map_err(|_| INVALID)?;
        }
        let mut root = String::new();
        if !self.volume.is_empty() || !self.mount.is_empty() {
            if !project(&self.volume)
                || !self.mount.starts_with('/')
                || self.mount.len() < 2
                || self.mount.contains("..")
                || self.mount.contains([':', '$', '\n'])
            {
                return Err(INVALID);
            }
            root.push_str(&format!("volumes:\n  \"{}\": {{}}\n", self.volume));
            service["volumes"] = json!([format!("{}:{}", self.volume, self.mount)]);
        }
        if !self.network.is_empty() {
            if !project(&self.network) || self.network == "host" {
                return Err(INVALID);
            }
            root.push_str(&format!(
                "networks:\n  \"{}\": {{external: true}}\n",
                self.network
            ));
            service["networks"] = json!([self.network]);
        }
        if !self.cpu.is_empty() {
            service["cpus"] = json!(
                self.cpu
                    .parse::<f64>()
                    .ok()
                    .filter(|v| *v > 0. && v.is_finite())
                    .ok_or(INVALID)?
            );
        }
        if !self.ram.is_empty() {
            service["mem_limit"] = json!(format!(
                "{}m",
                self.ram
                    .parse::<u32>()
                    .ok()
                    .filter(|v| *v >= 6)
                    .ok_or(INVALID)?
            ));
        }
        Ok(format!(
            "services:\n  \"{}\":\n{}{}",
            self.name,
            service
                .as_object()
                .ok_or(INVALID)?
                .iter()
                .map(|(k, v)| format!("    {k}: {v}\n"))
                .collect::<String>(),
            root
        ))
    }
    pub fn document(&self) -> Result<String, &'static str> {
        let raw = self.render()?;
        if !self.password_var.is_empty() && self.secret.is_empty() {
            return Err("请先设置密码");
        }
        if self.password_var.is_empty() {
            return Ok(raw);
        }
        Ok(raw.replace(
            &json!(SECRET).to_string(),
            &json!(self.secret.replace('$', "$$")).to_string(),
        ))
    }
    pub fn connection(
        &self,
        engine: &Profile,
        forwarded: &str,
    ) -> Option<(Profile, Zeroizing<String>)> {
        // A remote engine's loopback belongs to that host. Never attach the
        // service password to an arbitrary listener on the desktop.
        let remote = !engine.docker_pipe();
        if self.driver.is_empty()
            || (remote && !port(forwarded))
            || self.host.is_empty()
            || Self::new(&self.image).port != self.port
        {
            return None;
        }
        let mut p = Profile::new(self.driver);
        p.host = "127.0.0.1".into();
        p.name = self.name.clone();
        p.port = if remote { forwarded } else { &self.host }.parse().ok()?;
        p.user = self.user.clone();
        p.tls = false;
        if matches!(self.driver, "mysql" | "postgres") {
            p.database = self.db.clone();
        }
        Some((
            p,
            if remote {
                Zeroizing::default()
            } else {
                self.secret.clone()
            },
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn docker_ssh_requires_explicit_forwarding_without_a_service_secret() -> Result<(), &'static str>
    {
        let mut engine = Profile::new("docker");
        let mut ssh = Profile::new("ssh");
        ssh.name = "lab".into();
        ssh.host = "remote.test".into();
        ssh.user = "operator".into();
        engine.use_docker_ssh(&ssh)?;
        let mut spec = Spec::new("postgres:18-alpine");
        spec.secret.push_str("db-secret");
        assert!(spec.connection(&engine, "").is_none());
        let (db, secret) = spec.connection(&engine, "25432").ok_or("forward")?;
        assert_eq!(db.port, 25432);
        assert!(secret.is_empty());
        Ok(())
    }
    #[test]
    fn templates_are_scoped_and_secrets_not_in_preview() -> Result<(), &'static str> {
        let mut s = Spec::new("postgres:18-alpine");
        assert_eq!(s.mount, "/var/lib/postgresql");
        assert_eq!(Spec::new("postgres:16").mount, "/var/lib/postgresql/data");
        assert!(Spec::new("postgres:latest").render().is_err());
        assert!(Spec::new("private/mysql:8").password_var.is_empty());
        assert!(s.document().is_err());
        s.secret = Zeroizing::new("fake$sample".into());
        assert!(!s.render()?.contains("fake"));
        assert!(s.document()?.contains("fake$$sample"));
        s.extra = "5432:80".into();
        assert!(s.render().is_err());
        Ok(())
    }
}
