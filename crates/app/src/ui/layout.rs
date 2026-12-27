//! Disposable local geometry only. No user input, paths or session identifiers.
use super::theme;
use crate::egui::{self, containers::panel::PanelState};

pub(super) const NAVIGATOR: &str = "navigator";
pub(super) const FILES: &str = "ssh_files";
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 256;
const FILE: &str = "layout-v1.json";

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layout {
    pub size: [f32; 2],
    pub maximized: bool,
    pub navigation: f32,
    pub files: f32,
}
impl Default for Layout {
    fn default() -> Self {
        Self {
            size: [1240., 780.],
            maximized: false,
            navigation: theme::NAVIGATOR_WIDTH,
            files: theme::FILES_WIDTH,
        }
    }
}
impl Layout {
    fn folder() -> Option<PathBuf> {
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        base.is_absolute()
            .then(|| base.join("fdshell").join("Cache"))
    }
    pub fn load() -> Self {
        Self::folder()
            .and_then(|p| Self::read(&p))
            .unwrap_or_default()
    }
    fn read(folder: &Path) -> Option<Self> {
        let file = fs::File::open(folder.join(FILE)).ok()?;
        let mut bytes = Vec::with_capacity(LIMIT as usize + 1);
        file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > LIMIT as usize {
            return None;
        }
        let data: Self = serde_json::from_slice(&bytes).ok()?;
        ((670.0..=16384.).contains(&data.size[0])
            && (480.0..=16384.).contains(&data.size[1])
            && (186.0..=4096.).contains(&data.navigation)
            && (theme::FILES_MIN..=450.).contains(&data.files))
        .then_some(data)
    }
    // Called once at normal shutdown by the holder of the profile lock.
    pub fn save(&self) -> io::Result<()> {
        if let Some(folder) = Self::folder() {
            self.write(&folder)?;
        }
        Ok(())
    }
    fn write(&self, folder: &Path) -> io::Result<()> {
        if Self::read(folder) == Some(*self) {
            return Ok(());
        }
        fs::create_dir_all(folder)?;
        let tmp = folder.join(format!("layout-{}.tmp", std::process::id()));
        let mut output = fs::File::create_new(&tmp)?;
        let result = (|| {
            output.write_all(&serde_json::to_vec(self)?)?;
            drop(output);
            fs::rename(&tmp, folder.join(FILE))
        })();
        if result.is_err() {
            fs::remove_file(tmp)?;
        }
        result
    }
    pub fn observe(&mut self, ctx: &eframe::egui::Context) {
        ctx.input(|i| {
            let window = i.viewport();
            if window.minimized == Some(true) || window.fullscreen == Some(true) {
                return;
            }
            if let Some(maximized) = window.maximized {
                self.maximized = maximized;
            }
            if !self.maximized
                && let Some(rect) = window.inner_rect
                && (670.0..=16384.).contains(&rect.width())
                && (480.0..=16384.).contains(&rect.height())
            {
                self.size = [rect.width().round(), rect.height().round()];
            }
        });
    }
    // Do not overwrite a user's preferred width just because a smaller window
    // or another transient pane has temporarily clamped the available space.
    pub fn remember(ctx: &egui::Context, panel: &str, width: &mut f32, measured: f32, limit: f32) {
        if !measured.is_finite() {
            return;
        }
        if *width > limit && measured >= limit - 0.5 {
            // egui reuses its last rendered width ahead of default_width. Discard
            // only the transient clamped measurement so expansion restores it.
            ctx.data_mut(|data| data.remove::<PanelState>(egui::Id::new(panel)));
            return;
        }
        *width = measured.round().min(limit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_roundtrip_restores_both_panels() {
        for name in [NAVIGATOR, FILES] {
            let ctx = egui::Context::default();
            let mut preferred = 360.;
            for (limit, expected) in [(450., 360.), (253., 253.), (227., 227.), (450., 360.)] {
                let _ = ctx.run(Default::default(), |ctx| {
                    let panel = if name == NAVIGATOR {
                        egui::SidePanel::left(name)
                    } else {
                        egui::SidePanel::right(name)
                    };
                    let actual = panel
                        .default_width(preferred)
                        .width_range(180.0..=limit)
                        .show(ctx, |ui| ui.set_min_width(ui.available_width()))
                        .response
                        .rect
                        .width();
                    Layout::remember(ctx, name, &mut preferred, actual, limit);
                    assert_eq!(actual, expected);
                    assert_eq!(preferred, 360.);
                });
            }
            Layout::remember(&ctx, name, &mut preferred, 210., 240.);
            assert_eq!(preferred, 210.);
        }
    }

    #[test]
    fn cache_roundtrip_and_bad_input() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("fdshell-layout-{}", std::process::id()));
        fs::create_dir(&folder)?;
        let mut layout = Layout::default();
        layout.write(&folder)?;

        Layout::remember(
            &egui::Context::default(),
            FILES,
            &mut layout.files,
            250.,
            250.,
        );
        assert_eq!(layout.files, theme::FILES_WIDTH);
        Layout::remember(
            &egui::Context::default(),
            FILES,
            &mut layout.files,
            251.,
            410.,
        );
        layout.write(&folder)?;
        assert_eq!(Layout::read(&folder), Some(layout));
        for bytes in [
            b"{}".to_vec(),
            vec![b' '; 257],
            br#"{"size":[900,600],"maximized":false,"files":260,"navigation":205,"unexpected":1}"#
                .to_vec(),
        ] {
            fs::write(folder.join(FILE), bytes)?;
            assert!(Layout::read(&folder).is_none());
        }
        fs::remove_file(folder.join(FILE))?;
        fs::remove_dir(folder)
    }
}
