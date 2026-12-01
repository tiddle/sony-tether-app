//! The live-view picture.
//!
//! Frames arrive from the camera as JPEG, one after another, as fast as it sends them.
//! This decodes at most one per repaint and keeps only the newest, so a slow machine
//! drops frames rather than falling further behind — which is what a live view should
//! do. Queueing them would make the picture lag by however long the queue is.

use std::sync::Arc;

use camera_core::{FrameRef, LiveViewFrame};
use eframe::egui;

pub struct LiveView {
    /// The newest frame that has arrived and not been decoded yet.
    pending: Option<FrameRef>,
    /// The frame on screen, identified by where it lives, and its texture.
    showing: Option<(usize, egui::TextureHandle)>,
    /// Size of the frame on screen, for keeping the aspect ratio right.
    pixels: egui::Vec2,
    /// Counts frames, so the window can say whether anything is arriving at all.
    received: u64,
    note: String,
}

impl Default for LiveView {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveView {
    pub fn new() -> Self {
        Self {
            pending: None,
            showing: None,
            pixels: egui::Vec2::ZERO,
            received: 0,
            note: String::new(),
        }
    }

    /// A frame arrived. Cheap: nothing is decoded here.
    pub fn receive(&mut self, frame: FrameRef) {
        self.received += 1;
        self.pending = Some(frame);
    }

    /// Forget everything, as when the camera goes away.
    pub fn clear(&mut self) {
        self.pending = None;
        self.showing = None;
        self.pixels = egui::Vec2::ZERO;
        self.note.clear();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.decode_pending(ui);

        let size = ui.available_size();
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, egui::Color32::from_gray(20));

        let Some((_, texture)) = &self.showing else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if self.note.is_empty() {
                    "no live view".to_owned()
                } else {
                    self.note.clone()
                },
                egui::FontId::proportional(16.0),
                egui::Color32::DARK_GRAY,
            );
            return;
        };

        // Fit inside the space, keeping the shape, and never enlarge: a camera frame
        // blown up past its own size looks like a fault.
        let scale = (rect.width() / self.pixels.x)
            .min(rect.height() / self.pixels.y)
            .clamp(0.05, 1.0);
        let target = self.pixels * scale;
        let image_rect = egui::Rect::from_center_size(rect.center(), target);

        painter.image(
            texture.id(),
            image_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );

        if !self.note.is_empty() {
            painter.text(
                rect.left_bottom() + egui::vec2(8.0, -8.0),
                egui::Align2::LEFT_BOTTOM,
                &self.note,
                egui::FontId::proportional(12.0),
                egui::Color32::GRAY,
            );
        }
    }

    /// Decode the newest frame, once per repaint.
    fn decode_pending(&mut self, ui: &egui::Ui) {
        let Some(frame) = self.pending.take() else {
            return;
        };

        // The same frame should not be decoded twice; the pointer says which it is.
        let identity = Arc::as_ptr(&frame) as usize;
        if self.showing.as_ref().map(|(shown, _)| *shown) == Some(identity) {
            return;
        }

        match decode(&frame) {
            Ok(colour) => {
                let texture = ui.ctx().load_texture(
                    format!("live-view-{identity}"),
                    colour,
                    egui::TextureOptions::LINEAR,
                );
                self.pixels = egui::vec2(frame.width as f32, frame.height as f32);
                self.showing = Some((identity, texture));
                self.note = format!(
                    "{} x {}, {} frames",
                    frame.width, frame.height, self.received
                );
            }
            Err(err) => {
                self.note = format!("cannot decode a live-view frame: {err}");
            }
        }
    }
}

/// JPEG in, pixels out. The camera sends JPEG, and it is the only format it sends.
fn decode(frame: &LiveViewFrame) -> Result<egui::ColorImage, String> {
    let decoded = image::load_from_memory(&frame.jpeg).map_err(|err| err.to_string())?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();

    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}
