//! Copying text out of the message pane: the text selected in labels, and the pane's context
//! menu (*Copy*, *Copy all text*).
//!
//! egui copies a label selection on Ctrl+C by itself. It does not say what is selected, and it
//! collapses the selection when any mouse button is pressed on a label. So a plugin keeps the
//! text egui reports when a selection settles (`TextSelectionSettled`), and takes the secondary
//! clicks on its regions (the subject, a header, a body) out of the input before egui sees them:
//! the selection stays, and so does its highlight, while the menu is open.

use egui::text_selection::LabelSelectionState;
use egui::{Id, LayerId, Popup, PopupAnchor, PopupKind, Pos2, Rect, SetOpenCommand, Ui};

use app_front::i18n::Key;

use crate::theme::Tokens;

/// The label selection, and the secondary clicks on the regions with a copy menu.
#[derive(Debug, Default)]
struct Selected {
    /// The text of the last settled selection; empty once a primary press starts another.
    text: String,
    /// Where the last pass drew each region.
    regions: Vec<(Id, Rect, LayerId)>,
    /// The region the secondary button went down on, until it is released.
    pressed: Option<Id>,
    /// The region that got a secondary click, until its menu opens.
    clicked: Option<Id>,
}

impl Selected {
    /// The region at `pos`, unless something lies over it.
    fn region_at(&self, ctx: &egui::Context, pos: Pos2) -> Option<Id> {
        let layer = ctx.layer_id_at(pos)?;
        self.regions
            .iter()
            .find(|(_, rect, on)| *on == layer && rect.contains(pos))
            .map(|(region, ..)| *region)
    }

    /// Whether a secondary press or release at `pos` belongs to a region, and not to egui.
    fn takes(&mut self, ctx: &egui::Context, pos: Pos2, pressed: bool) -> bool {
        let region = self.region_at(ctx, pos);
        if pressed {
            self.pressed = region;
            return region.is_some();
        }
        let Some(on) = self.pressed.take() else {
            return false;
        };
        if region == Some(on) {
            self.clicked = region;
        }
        true
    }
}

impl egui::Plugin for Selected {
    fn debug_name(&self) -> &'static str {
        "dail::selection"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // A primary press ends the selection or starts a new one, which settles on release.
        let starts = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                }
            )
        });
        if starts {
            self.text.clear();
        }
        input.events.retain(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                ..
            } => !self.takes(ctx, *pos, *pressed),
            _ => true,
        });
        // The pass that follows says again where the regions are.
        self.regions.clear();
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::TextSelectionSettled(text) = command {
                self.text.clone_from(text);
            }
        }
    }
}

/// The text selected in labels, if any.
pub fn selected(ctx: &egui::Context) -> String {
    // egui drops a selection without a report, e.g. when its text leaves the screen.
    let stands = ctx.with_plugin(|labels: &mut LabelSelectionState| labels.has_selection());
    if stands != Some(true) {
        return String::new();
    }
    ctx.with_plugin(|selected: &mut Selected| selected.text.clone())
        .unwrap_or_default()
}

/// The context menu of a region of selectable text (the subject, a message's header or its
/// body): *Copy* the selection and *Copy all text* (`all`). A secondary click anywhere in `rect` opens it at the pointer. The
/// labels keep their own clicks and drags: nothing is laid over them.
pub fn context_menu(ui: &Ui, t: &Tokens, rect: Rect, region: Id, all: impl FnOnce() -> String) {
    let ctx = ui.ctx().clone();
    // Added once: a plugin of a type already there is ignored.
    ctx.add_plugin(Selected::default());
    let id = region.with("copy-menu");
    let rect = rect.intersect(ui.clip_rect());
    let layer = ui.layer_id();
    let clicked = ctx
        .with_plugin(|selected: &mut Selected| {
            selected.regions.push((region, rect, layer));
            selected.clicked.take_if(|on| *on == region).is_some()
        })
        .unwrap_or_default();
    // A long press on a touch screen is a secondary click without a secondary button.
    // The context's locks do not nest: read the pointer first, then ask whose layer it is on.
    let (pos, long_press) =
        ctx.input(|i| (i.pointer.interact_pos(), i.pointer.secondary_clicked()));
    let long_press = long_press
        && pos.is_some_and(|pos| rect.contains(pos) && ctx.layer_id_at(pos) == Some(layer));
    let open = clicked || long_press;
    if open {
        // Now: the primary press on *Copy* ends the selection.
        let text = selected(&ctx);
        ctx.data_mut(|data| data.insert_temp(id, text));
    }
    Popup::new(id, ctx.clone(), PopupAnchor::PointerFixed, layer)
        .kind(PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .style(egui::containers::menu::menu_style)
        .gap(0.0)
        .open_memory(open.then_some(SetOpenCommand::Bool(true)))
        .show(|ui| {
            let text: String = ctx.data(|data| data.get_temp(id)).unwrap_or_default();
            if ui
                .add_enabled(!text.is_empty(), egui::Button::new(t.s(Key::Copy)))
                .clicked()
            {
                ctx.copy_text(text);
                ui.close();
            }
            if ui.button(t.s(Key::CopyAllText)).clicked() {
                ctx.copy_text(all());
                ui.close();
            }
        });
}
