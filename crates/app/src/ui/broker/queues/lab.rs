//! Real local profiles, rendered egui controls and pointer input. No persisted book.
use super::*;

use crate::ui::ops_lab::{TestResult, check_form, click, frame, scene};
mod visual;

fn fixture(driver: &str, port: u16) -> Profile {
    let mut p = Profile::new(driver);
    p.name = format!("loopback-{driver}");
    p.host = "127.0.0.1".into();
    p.port = port;
    p.tls = false;
    p
}

fn settle(ctx: &egui::Context, w: &mut Workspace, p: &Profile, rt: &Runtime) -> TestResult {
    frame(ctx, vec![], |ui| w.show(ui, p, rt));
    if let Some(job) = &mut w.pending {
        rt.block_on(&mut job.task)?;
        frame(ctx, vec![], |ui| w.show(ui, p, rt));
    }
    assert_eq!(w.error, "", "{} operation", p.driver);
    Ok(())
}

#[test]
#[ignore = "Read-only lab on loopback. Requires mq/start.ps1."]
fn queue_lab_navigation() -> TestResult {
    let rt = Runtime::new()?;
    for (driver, port) in [("kafka", 19092), ("rocketmq", 19876), ("rabbitmq", 15673)] {
        let mut p = fixture(driver, port);
        let secret = if driver == "rabbitmq" {
            p.user = "guest".into();
            p.management = "15674".into();
            "guest"
        } else {
            ""
        };
        check_form(&p, secret)?;
        let ctx = scene();
        let mut w = Workspace::default();
        if driver == "rabbitmq" {
            w.password = Zeroizing::new(secret.to_owned());
            click(&ctx, l("连接"), |ui| w.show(ui, &p, &rt))?;
        }
        settle(&ctx, &mut w, &p, &rt)?;
        w.filter = "fdshell-demo".into();
        click(&ctx, "fdshell-demo", |ui| w.show(ui, &p, &rt))?;
        settle(&ctx, &mut w, &p, &rt)?;
        assert_eq!(w.request.target, "fdshell-demo");
        if driver == "rabbitmq" {
            for (tab, label) in [(1, "交换机"), (2, "绑定"), (0, "队列")] {
                click(&ctx, l(label), |ui| {
                    ui.set_width(320.);
                    w.navigation(ui, &p, &rt)
                })?;
                settle(&ctx, &mut w, &p, &rt)?;
                assert_eq!(w.tab, tab, "{driver} {label}");
                assert!(!w.resources.is_empty());
                if tab == 1 {
                    click(&ctx, "fdshell-lab", |ui| w.show(ui, &p, &rt))?;
                    assert_eq!(w.request.exchange, "fdshell-lab");
                    click(&ctx, l("默认"), |ui| w.show(ui, &p, &rt))?;
                    assert!(w.request.exchange.is_empty());
                }
            }
            assert!(w.history.rows.is_empty());
        } else {
            assert!(w.partitions.len() >= 2);
            let second = w.partitions[1].name.clone();
            click(&ctx, &second, |ui| w.show(ui, &p, &rt))?;
            assert_eq!(w.request.partition, 1);
            for title in ["最新", "时间", "5 min", "取消", "读取"] {
                click(&ctx, l(title), |ui| w.show(ui, &p, &rt))?;
            }
            settle(&ctx, &mut w, &p, &rt)?;
            assert_eq!(w.request.timestamp, 0);
            assert!(!w.history.rows.is_empty());
            w.group = "fdshell_lab_sample32".into();
            click(&ctx, l("查询积压"), |ui| w.show(ui, &p, &rt))?;
            settle(&ctx, &mut w, &p, &rt)?;
            assert!(w.partitions.iter().any(|row| row.metrics.is_some()));
            if driver == "kafka" {
                for (tab, label) in [(1, "消费组"), (2, "Broker"), (0, "主题")] {
                    click(&ctx, l(label), |ui| {
                        ui.set_width(320.);
                        w.navigation(ui, &p, &rt)
                    })?;
                    settle(&ctx, &mut w, &p, &rt)?;
                    assert_eq!(w.tab, tab, "{driver} {label}");
                }
            }
        }
        eprintln!("{driver} navigation OK");
    }
    Ok(())
}

#[test]
#[ignore = "Temporary Mosquitto only, FDSHELL_MQTT_PORTS"]
fn local_broker_pointer_roundtrip() -> TestResult {
    let ports = std::env::var("FDSHELL_MQTT_PORTS")?;
    let mut p = fixture("mqtt", ports.split(',').next().ok_or("port")?.parse()?);
    p.protect = false;
    check_form(&p, "")?;
    let rt = Runtime::new()?;
    let ctx = scene();
    let mut mqtt = super::super::Workspace::with_publish_template();
    for label in ["连接", "订阅", "发布", "断开"] {
        if label == "订阅" {
            mqtt.filter = "lab/回环".into();
        }
        click(&ctx, l(label), |ui| mqtt.show(ui, &p, &rt))?;
        let start = Instant::now();
        loop {
            mqtt.poll(&ctx, &p, &rt);
            assert_eq!(mqtt.error, "");
            let done = match label {
                "连接" => mqtt.ready,
                "订阅" => mqtt.subs.contains_key("lab/回环") && mqtt.draft.topic == "lab/回环",
                "发布" => mqtt.history.counts() == [1, 1],
                _ => mqtt.session.is_none(),
            };
            if done {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(6), "{label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}
