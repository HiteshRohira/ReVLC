//! Audio visualisations (VLC's Audio → Visualizations): which there are, the
//! command that lists the ones this libVLC can draw, and the macOS menu bar's
//! choices. libVLC draws them; see `vlc_visual.rs`.

use serde::{Deserialize, Serialize};

/// What's drawn while media without video plays. Saved in the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Visualisation {
    /// VLC's default.
    #[default]
    Off,
    Spectrometer,
    Scope,
    Spectrum,
    VuMeter,
    Goom,
    #[serde(rename = "projectm")]
    ProjectM,
    #[serde(rename = "glspectrum")]
    Spectrum3d,
}

impl Visualisation {
    /// In VLC's menu order.
    pub const ALL: [Self; 8] =
        [Self::Off, Self::Spectrometer, Self::Scope, Self::Spectrum, Self::VuMeter, Self::Goom, Self::ProjectM, Self::Spectrum3d];

    /// The name libVLC's "visual" variable takes; empty for none.
    pub fn vlc_name(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Spectrometer => "spectrometer",
            Self::Scope => "scope",
            Self::Spectrum => "spectrum",
            Self::VuMeter => "vuMeter",
            Self::Goom => "goom",
            Self::ProjectM => "projectm",
            Self::Spectrum3d => "glspectrum",
        }
    }

    /// The libVLC module that draws it. The first four are one module's effects.
    pub fn module(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Spectrometer | Self::Scope | Self::Spectrum | Self::VuMeter => "visual",
            Self::Goom | Self::ProjectM | Self::Spectrum3d => self.vlc_name(),
        }
    }

    /// These draw with OpenGL straight into the video window, rather than
    /// handing pictures to libVLC's video output.
    pub fn uses_opengl(self) -> bool {
        matches!(self, Self::ProjectM | Self::Spectrum3d)
    }
}

/// The visualisations this libVLC has and can draw in ReVLC's window, "off" first.
#[tauri::command]
pub(crate) async fn visualisations(player: super::Player) -> Result<Vec<Visualisation>, String> {
    super::off_shared(player, |shared| shared.engine.visualisations()).await
}

/// The Visualisation submenu of the macOS menu bar's Audio menu.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod menu_bar {
    use tauri::menu::{CheckMenuItem, MenuItemKind, Submenu};
    use tauri::{AppHandle, Runtime};

    use super::Visualisation;

    const PREFIX: &str = "visualisation:";

    /// What VLC's macOS build comes with. (No projectM or 3D spectrum: those
    /// need an OpenGL window of their own, which libVLC 3 can't make there.)
    const CHOICES: [(Visualisation, &str); 6] = [
        (Visualisation::Off, "Off"),
        (Visualisation::Spectrometer, "Spectrometer"),
        (Visualisation::Scope, "Scope"),
        (Visualisation::Spectrum, "Spectrum"),
        (Visualisation::VuMeter, "VU Meter"),
        (Visualisation::Goom, "Goom"),
    ];

    fn id(choice: Visualisation) -> String {
        format!("{PREFIX}{}", choice.vlc_name())
    }

    /// The choice a menu item stands for.
    pub fn choice(id: &str) -> Option<Visualisation> {
        let name = id.strip_prefix(PREFIX)?;
        Visualisation::ALL.into_iter().find(|v| v.vlc_name() == name)
    }

    pub fn build<R: Runtime>(app: &AppHandle<R>, current: Visualisation) -> tauri::Result<Submenu<R>> {
        let menu = Submenu::new(app, "Visualisation", true)?;
        for (choice, label) in CHOICES {
            menu.append(&CheckMenuItem::with_id(app, id(choice), label, true, choice == current, None::<&str>)?)?;
        }
        Ok(menu)
    }

    /// Puts the check mark on `current`: macOS flips the clicked item's own,
    /// and the choice can also change in the player's menu.
    pub fn sync<R: Runtime>(app: &AppHandle<R>, current: Visualisation) {
        fn check<R: Runtime>(items: Vec<MenuItemKind<R>>, current: Visualisation) {
            for item in items {
                match item {
                    MenuItemKind::Submenu(menu) => check(menu.items().unwrap_or_default(), current),
                    MenuItemKind::Check(item) => {
                        if let Some(choice) = choice(&item.id().0) {
                            let _ = item.set_checked(choice == current);
                        }
                    }
                    _ => {}
                }
            }
        }
        let handle = app.clone();
        // Queued rather than waited for: the caller holds the settings.
        let _ = app.run_on_main_thread(move || {
            if let Some(menu) = handle.menu() {
                check(menu.items().unwrap_or_default(), current);
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn menu_ids_stand_for_their_choice() {
            for (v, _) in CHOICES {
                assert_eq!(choice(&id(v)), Some(v));
            }
            assert_eq!(choice("mute"), None);
            assert_eq!(choice("visualisation:nonsense"), None);
        }
    }
}
