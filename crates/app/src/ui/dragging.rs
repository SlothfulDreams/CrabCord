//! Dragging servers, folders and channels to new places in their lists.

use crabcord_api::Snowflake;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::palette;

/// What's being dragged.
#[derive(Debug, Clone, Copy)]
pub enum Dragged {
    Guild(Snowflake),
    Folder(i64),
    Channel(Snowflake),
}

/// What follows the pointer while dragging: the thing's name.
pub struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(palette.panel)
            .border_1()
            .border_color(palette.divider)
            .text_sm()
            .text_color(palette.text)
            .child(self.0.clone())
    }
}

/// Builds the label shown while `name` is dragged.
pub fn label(
    name: impl Into<SharedString>,
) -> impl Fn(&Dragged, Point<Pixels>, &mut Window, &mut App) -> Entity<DragLabel> + 'static {
    let name = name.into();
    move |_, _, _, cx| cx.new(|_| DragLabel(name.clone()))
}
