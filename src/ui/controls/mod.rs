// @author kongweiguang

//! Thin root-package facade forwarding shared shell controls to `gmark_ui::controls`.

pub(crate) use gmark_ui::controls::{centered_column_ratio, centered_column_width, ui_tooltip};

pub(crate) mod switch {
    pub(crate) use gmark_ui::controls::switch::Switch;
}
