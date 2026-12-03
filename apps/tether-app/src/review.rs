//! The "last capture" view: decode one file from disk and draw it.
//!
//! Decoding happens once per file, on the frame where the path changes, and the
//! result is kept in a texture. Redrawing a frame costs one textured quad.

use std::path::{Path, PathBuf};

use camera_core::session;
use eframe::egui;

pub struct PhotoView {
    /// What the caller wants shown. `None` means nothing yet.
    requested: Option<PathBuf>,
    /// A picture we already hold the bytes of — the camera's own post-view of the shot
    /// just taken, which arrives before the file does.
    in_memory: Option<(String, Vec<u8>)>,
    /// What has actually been decoded, so a change can be detected.
    loaded: Option<PathBuf>,
    texture: Option<egui::TextureHandle>,
    /// Size of the decoded image in pixels, used to keep the aspect ratio.
    pixels: egui::Vec2,
    /// One line under nothing: file name, dimensions, size on disk.
    caption: String,
    /// What this picture is: the small copy the camera renders, or the file itself.
    ///
    /// Worth a line of its own, because the two look identical on screen at this size and
    /// nothing else distinguishes them. "Why am I looking at the full image rather than
    /// the preview?" is a question the app should answer rather than prompt.
    note: String,
    /// Why nothing is drawn, when nothing is drawn.
    reason: String,
}

impl Default for PhotoView {
    fn default() -> Self {
        Self::new()
    }
}

impl PhotoView {
    pub fn new() -> Self {
        Self {
            requested: None,
            in_memory: None,
            loaded: None,
            texture: None,
            pixels: egui::Vec2::ZERO,
            caption: String::new(),
            note: String::new(),
            reason: String::new(),
        }
    }

    /// Show a picture we already have the bytes of.
    ///
    /// Used for the post-view image: the camera hands over its own rendering of the
    /// shot just taken, seconds before the file could possibly be transferred.
    pub fn show_bytes(&mut self, label: impl Into<String>, jpeg: Vec<u8>) {
        self.in_memory = Some((label.into(), jpeg));
        self.requested = None;
        self.loaded = None;
        self.texture = None;
        self.pixels = egui::Vec2::ZERO;
        self.caption.clear();
        // Cleared too, or the camera's post-view would carry a note about whichever file
        // was on screen before it.
        self.note.clear();
        self.reason.clear();
    }

    /// Ask for a file, or for nothing. Cheap: the work happens in `ui`.
    pub fn show(&mut self, path: Option<PathBuf>) {
        self.show_with_note(path, String::new());
    }

    /// The same, saying what the picture is.
    pub fn show_with_note(&mut self, path: Option<PathBuf>, note: impl Into<String>) {
        self.in_memory = None;
        self.note = note.into();

        if path != self.requested {
            self.requested = path;
            self.loaded = None;
            self.texture = None;
            self.pixels = egui::Vec2::ZERO;
            self.caption.clear();
            self.reason.clear();
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.requested.as_deref()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if let Some((label, jpeg)) = self.in_memory.clone() {
            self.show_in_memory(ui, &label, &jpeg);
            return;
        }

        let Some(path) = self.requested.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new("nothing captured yet").weak());
            });
            return;
        };

        if self.loaded.as_deref() != Some(path.as_path()) {
            self.load(ui.ctx(), &path);
        }

        self.draw(ui);
    }

    /// The caption and the picture, shared by both ways of getting here.
    fn draw(&mut self, ui: &mut egui::Ui) {
        if !self.note.is_empty() {
            ui.label(egui::RichText::new(&self.note).color(egui::Color32::LIGHT_BLUE));
        }
        if !self.caption.is_empty() {
            ui.label(egui::RichText::new(&self.caption).weak());
        }

        let Some(texture) = &self.texture else {
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new(&self.reason).weak());
            });
            return;
        };

        // Fit inside the remaining space without cropping or distorting. Never
        // enlarge past 1:1, because a 33 MP file blown up looks like a bug.
        let available = ui.available_size();
        let scale = (available.x / self.pixels.x)
            .min(available.y / self.pixels.y)
            .clamp(0.05, 1.0);
        let target = self.pixels * scale;

        ui.with_layout(
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    texture.id(),
                    target,
                )));
            },
        );
    }

    /// Decode and draw bytes we were handed, rather than a file on disk.
    fn show_in_memory(&mut self, ui: &mut egui::Ui, label: &str, jpeg: &[u8]) {
        let identity = jpeg.as_ptr() as usize;
        let already = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.as_os_str() == format!("memory:{identity}").as_str());

        if !already {
            self.loaded = Some(PathBuf::from(format!("memory:{identity}")));
            self.texture = None;
            self.reason.clear();

            match image::load_from_memory(jpeg) {
                Ok(decoded) => {
                    let rgba = decoded.to_rgba8();
                    let (width, height) = rgba.dimensions();
                    self.pixels = egui::vec2(width as f32, height as f32);
                    let pixels = egui::ColorImage::from_rgba_unmultiplied(
                        [width as usize, height as usize],
                        rgba.as_raw(),
                    );
                    self.texture = Some(ui.ctx().load_texture(
                        format!("post-view-{identity}"),
                        pixels,
                        egui::TextureOptions::LINEAR,
                    ));
                    self.caption =
                        format!("{label}  {width} x {height}  (the camera's own preview)");
                }
                Err(err) => {
                    self.caption = label.to_owned();
                    self.reason = format!("cannot decode the camera's preview: {err}");
                }
            }
        }

        self.draw(ui);
    }

    fn load(&mut self, ctx: &egui::Context, path: &Path) {
        self.loaded = Some(path.to_path_buf());
        self.texture = None;
        self.pixels = egui::Vec2::ZERO;
        self.reason.clear();

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        let size = file_size_text(bytes);
        let extension = session::extension_of(path).unwrap_or_default();

        /*
         * A raw file has no picture in it we can decode — but the camera put one in
         * there for exactly this. Showing the preview costs nothing and is honest:
         * it is what the camera rendered, not a raw development we pretend to do.
         */
        let decoded = if session::is_raw_extension(&extension) {
            match camera_core::raw::embedded_jpeg(path) {
                Ok(Some(jpeg)) => {
                    self.caption = format!("{name}  {size}  (camera preview)");
                    image::load_from_memory(&jpeg)
                }
                Ok(None) => {
                    self.caption = format!("{name}  {size}");
                    self.reason = format!(
                        ".{extension} carries no preview we can find. Set the camera to \
                         RAW+JPEG and the review tab gets a full-size picture to show."
                    );
                    return;
                }
                Err(err) => {
                    self.caption = format!("{name}  {size}");
                    self.reason = format!("cannot read the preview out of .{extension}: {err}");
                    return;
                }
            }
        } else if session::is_viewable_extension(&extension) {
            image::open(path)
        } else {
            self.caption = name;
            self.reason = format!("cannot display .{extension}");
            return;
        };

        match decoded {
            Ok(decoded) => {
                let rgba = decoded.to_rgba8();
                let (width, height) = rgba.dimensions();
                self.pixels = egui::vec2(width as f32, height as f32);
                let pixels = egui::ColorImage::from_rgba_unmultiplied(
                    [width as usize, height as usize],
                    rgba.as_raw(),
                );
                self.texture = Some(ctx.load_texture(
                    format!("capture:{name}"),
                    pixels,
                    egui::TextureOptions::LINEAR,
                ));

                // The caption keeps the preview note when there is one, so nobody
                // mistakes a camera preview for the raw file itself.
                let preview_note = if session::is_raw_extension(&extension) {
                    "  (camera preview)"
                } else {
                    ""
                };
                self.caption = format!("{name}  {width} x {height}  {size}{preview_note}");
            }
            Err(err) => {
                self.caption = name;
                self.reason = format!("cannot decode: {err}");
            }
        }
    }
}

/// Sizes as a person reads them: kilobytes for small files, megabytes for
/// photographs. A 14 kB file shown as "0.0 MB" looks like a bug.
fn file_size_text(bytes: u64) -> String {
    const MIB: f64 = 1_048_576.0;
    let value = bytes as f64;
    if value >= MIB {
        format!("{:.1} MB", value / MIB)
    } else {
        format!("{:.0} kB", value / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::file_size_text;

    #[test]
    fn sizes_read_sensibly() {
        assert_eq!(file_size_text(0), "0 kB");
        assert_eq!(file_size_text(14_484), "14 kB");
        assert_eq!(file_size_text(1_048_576), "1.0 MB");
        assert_eq!(file_size_text(33_554_432), "32.0 MB");
    }
}
