use super::*;
pub(super) const GROUPS: &[(&str, &str)] = &[
    (
        "常用镜像",
        "nginx redis postgres mysql alpine ubuntu rabbitmq busybox",
    ),
    (
        "数据库",
        "postgres mysql mariadb mongo clickhouse/clickhouse-server cockroachdb/cockroach neo4j influxdb timescale/timescaledb cassandra couchdb percona",
    ),
    (
        "缓存",
        "redis valkey/valkey memcached redis/redis-stack-server eqalpha/keydb",
    ),
    (
        "消息队列",
        "apache/kafka apache/rocketmq rabbitmq emqx/emqx eclipse-mosquitto nats apachepulsar/pulsar bitnami/etcd",
    ),
    (
        "Web 服务",
        "nginx httpd caddy traefik haproxy varnish tomcat wordpress ghost envoyproxy/envoy",
    ),
    (
        "开发环境",
        "node python golang eclipse-temurin amazoncorretto maven gradle php ruby rust swift dart gcc julia perl",
    ),
    (
        "操作系统",
        "alpine ubuntu debian busybox fedora rockylinux/rockylinux almalinux archlinux opensuse/leap",
    ),
    (
        "运维监控",
        "grafana/grafana prom/prometheus grafana/loki prom/node-exporter louislam/uptime-kuma jaegertracing/all-in-one netdata/netdata",
    ),
    (
        "DevOps",
        "jenkins/jenkins gitlab/gitlab-ce gitea/gitea registry sonarqube hashicorp/vault hashicorp/consul",
    ),
    (
        "存储",
        "minio/minio nextcloud owncloud/server syncthing/syncthing",
    ),
    (
        "搜索引擎",
        "elasticsearch kibana logstash opensearchproject/opensearch getmeili/meilisearch solr",
    ),
    (
        "AI 服务",
        "ollama/ollama qdrant/qdrant semitechnologies/weaviate",
    ),
];
pub(super) fn group(repo: &str) -> &'static str {
    GROUPS
        .iter()
        .skip(1)
        .find(|(_, names)| names.split_whitespace().any(|s| s == repo))
        .map_or("Docker Hub", |(group, _)| group)
}
fn marks() -> Option<std::path::PathBuf> {
    Some(
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("fdshell")
            .join("hub-stars.txt"),
    )
}
pub(super) fn favorites() -> Vec<String> {
    let Some(path) = marks() else { return vec![] };
    if !path.metadata().is_ok_and(|s| s.len() <= 64 * 1024) {
        return vec![];
    }
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 180
                && s.bytes()
                    .all(|x| x.is_ascii_alphanumeric() || b"-_./".contains(&x))
        })
        .take(300)
        .map(str::to_owned)
        .collect()
}
pub(super) fn save(list: &[String]) -> std::io::Result<()> {
    let path = marks().ok_or(std::io::ErrorKind::NotFound)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let new = path.with_extension("new");
    let mut f = std::fs::File::create_new(&new)?;
    use std::io::Write;
    let result = f.write_all(list.join("\n").as_bytes());
    drop(f);
    if let Err(e) = result.and_then(|()| std::fs::rename(&new, &path)) {
        let _ = std::fs::remove_file(new);
        return Err(e);
    }
    Ok(())
}
pub(super) fn recent(ui: &Ui, add: Option<&str>) -> Vec<String> {
    ui.ctx().data_mut(|d| {
        let key = egui::Id::new("hub-recent");
        let values = d.get_temp_mut_or_default::<Vec<String>>(key);
        if let Some(repo) = add {
            values.retain(|n| n != repo);
            values.insert(0, repo.into());
            values.truncate(16);
        }
        values.clone()
    })
}
#[test]
fn catalog_has_distinct_repositories() {
    let unique = GROUPS
        .iter()
        .flat_map(|(_, s)| s.split_whitespace())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(unique.len() >= 65);
}
