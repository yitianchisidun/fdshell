//! Compile-time catalog of planned services. No network drivers are loaded.

pub mod commands;

use fdshell_contracts::{Service, Surface};

/// Available native drivers.
pub const SERVICES: &[Service] = &[
    Service {
        id: "mysql",
        label: "MySQL",
        surface: Surface::Relational,
    },
    Service {
        id: "redis",
        label: "Redis",
        surface: Surface::Keyspace,
    },
    Service {
        id: "postgres",
        label: "PostgreSQL",
        surface: Surface::Relational,
    },
    Service {
        id: "ssh",
        label: "SSH / SFTP",
        surface: Surface::Remote,
    },
    Service {
        id: "mqtt",
        label: "MQTT",
        surface: Surface::Messaging,
    },
    Service {
        id: "kafka",
        label: "Kafka",
        surface: Surface::Queue,
    },
    Service {
        id: "rocketmq",
        label: "RocketMQ",
        surface: Surface::Queue,
    },
    Service {
        id: "rabbitmq",
        label: "RabbitMQ",
        surface: Surface::Queue,
    },
    Service {
        id: "docker",
        label: "Docker",
        surface: Surface::Containers,
    },
    Service {
        id: "dm",
        label: "达梦 DM8",
        surface: Surface::Relational,
    },
];

/// Top-level navigation, independent of the number of installed drivers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Category {
    /// Search all configured connections.
    #[default]
    All,
    /// Remote server sessions and file transfers.
    Ssh,
    /// Relational databases, including MySQL and PostgreSQL.
    Database,
    /// Redis key spaces.
    Redis,
    /// Publish and subscribe clients.
    Messaging,
    /// Message brokers.
    Queue,
    /// Reserved category without a first-release adapter.
    Docker,
}

impl Category {
    fn includes(self, service: &Service) -> bool {
        self == Self::All
            || self
                == match service.surface {
                    Surface::Remote => Self::Ssh,
                    Surface::Keyspace => Self::Redis,
                    Surface::Messaging => Self::Messaging,
                    Surface::Queue => Self::Queue,
                    Surface::Containers => Self::Docker,
                    Surface::Relational => Self::Database,
                }
    }

    /// Only registered drivers are offered for the current category.
    pub fn choices(self) -> impl Iterator<Item = &'static Service> {
        SERVICES
            .iter()
            .filter(move |service| self.includes(service))
    }
}

/// A local display record. Do not put credentials in the name.
#[derive(Clone, Copy, Debug)]
pub struct Connection<'a> {
    /// User-facing connection alias.
    pub name: &'a str,
    /// The registered service behind the alias.
    pub service: &'a Service,
}

/// Filter aliases by category and case-insensitive substring, preserving input order.
/// An empty or blank query lists all matching entries without network traffic.
pub fn search<'a>(
    connections: &'a [Connection<'a>],
    category: Category,
    query: &str,
) -> impl Iterator<Item = &'a Connection<'a>> {
    let term = query.trim().to_lowercase();
    connections.iter().filter(move |connection| {
        category.includes(connection.service)
            && (term.is_empty() || connection.name.to_lowercase().contains(&term))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn connection_choices_are_scoped_to_the_active_category() {
        let ids = |category: Category| category.choices().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(Category::Ssh), ["ssh"]);
        assert_eq!(ids(Category::Redis), ["redis"]);
        assert_eq!(ids(Category::Database), ["mysql", "postgres", "dm"]);
        assert_eq!(ids(Category::All).len(), SERVICES.len());
        assert_eq!(ids(Category::Docker), ["docker"]);
    }

    #[test]
    fn categories_group_all_drivers() {
        let entries: Vec<_> = SERVICES
            .iter()
            .map(|service| Connection {
                name: service.label,
                service,
            })
            .collect();
        for (group, size) in [
            (Category::All, 10),
            (Category::Queue, 3),
            (Category::Ssh, 1),
            (Category::Database, 3),
            (Category::Redis, 1),
            (Category::Messaging, 1),
            (Category::Docker, 1),
        ] {
            assert_eq!(search(&entries, group, "  ").count(), size);
        }
    }

    #[test]
    fn names_match_chinese_and_mixed_case_without_losing_duplicates() {
        let entries: Vec<_> = SERVICES
            .iter()
            .map(|service| Connection {
                name: "订单-Dev",
                service,
            })
            .collect();
        assert_eq!(
            search(&entries, Category::Database, " 订单-dEV ").count(),
            3
        );
        assert_eq!(
            search(&entries, Category::All, "单").count(),
            SERVICES.len()
        );
        assert_eq!(search(&entries, Category::All, "missing").count(), 0);
    }

    #[test]
    fn ids_are_unique_and_scope_is_explicit() {
        let ids: HashSet<_> = SERVICES.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), SERVICES.len());
        assert_eq!(
            ids,
            HashSet::from([
                "mysql", "redis", "postgres", "ssh", "mqtt", "kafka", "rocketmq", "rabbitmq",
                "docker", "dm"
            ])
        );
    }
}
