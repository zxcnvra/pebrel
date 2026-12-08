//! Resource table: sortable header, virtualized rows, status dots.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px, relative,
};

use super::{KubeTabView, Loadable};
use crate::gpui_shell::prelude::*;
use crate::i18n::Message;
use crate::kube_model::{KubeRow, Tone};

const ROW_HEIGHT: f32 = 34.0;

pub(super) fn tone_color(tone: Tone, cx: &gpui::App) -> Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Ok => theme.success,
        Tone::Pending => theme.info,
        Tone::Warning => theme.warning,
        Tone::Error => theme.danger,
        Tone::Neutral => theme.muted_foreground,
    }
}

impl KubeTabView {
    pub(super) fn render_table(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let language = crate::gpui_shell::config::ui_language(cx);
        let columns = self.kind.columns();
        let rows = Rc::new(self.visible_rows(cx));
        let shown = Rc::new(self.shown_columns(rows.first()));
        let total: f32 = shown.iter().filter_map(|ix| columns.get(*ix)).map(|c| c.width).sum();
        let count = rows.len();

        let status = match &self.list {
            Loadable::Loading => Some(
                h_flex()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(language.text(Message::KubeTabLoading).to_owned())
                    .into_any_element(),
            ),
            Loadable::Failed(error) => Some(
                div().text_color(theme.danger).truncate().child(error.clone()).into_any_element(),
            ),
            _ => self.loaded_at.map(|at| {
                let seconds = at.elapsed().as_secs() as i64;
                div()
                    .child(language.format(
                        Message::KubeTabUpdated,
                        &[("age", &crate::kube_model::format_age(seconds))],
                    ))
                    .into_any_element()
            }),
        };

        let toolbar = h_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .gap_2()
            .items_center()
            .child(div().font_semibold().child(self.kind.label()))
            .child(div().text_color(theme.muted_foreground).child(format!("· {count}")))
            .child(div().flex_1())
            .child(div().text_xs().text_color(theme.muted_foreground).min_w_0().children(status));

        let (sort_column, descending) = self.sort;
        let header = h_flex()
            .w_full()
            .flex_shrink_0()
            .h(px(30.0))
            .px_4()
            .items_center()
            .border_b_1()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.muted.opacity(0.35))
            .children(shown.iter().filter_map(|ix| columns.get(*ix).map(|c| (*ix, c))).map(
                |(ix, column)| {
                    let active = ix == sort_column;
                    h_flex()
                        .id(("kube-col", ix))
                        .w(relative(column.width / total))
                        .min_w_0()
                        .pr_2()
                        .gap_1()
                        .items_center()
                        .cursor_pointer()
                        .text_xs()
                        .font_semibold()
                        .text_color(if active { theme.foreground } else { theme.muted_foreground })
                        .hover(|cell| cell.text_color(theme.foreground))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_sort(ix, cx)))
                        .child(div().truncate().child(column.title.to_uppercase()))
                        .when(active, |cell| {
                            cell.child(
                                Icon::new(if descending {
                                    IconName::SortDescending
                                } else {
                                    IconName::SortAscending
                                })
                                .size(px(12.0)),
                            )
                        })
                },
            ));

        let body = if count == 0 && matches!(self.list, Loadable::Ready(())) {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(language.text(Message::KubeTabEmpty).to_owned())
                .into_any_element()
        } else {
            let selected = self.selected.clone();
            gpui::uniform_list(
                "kube-rows",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|ix| {
                            this.render_row(&rows[ix], ix, &shown, total, selected.as_ref(), cx)
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.table_scroll)
            .flex_1()
            .w_full()
            .into_any_element()
        };

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Column indices to draw. With the detail panel open the table keeps only
    /// name, status and age so nothing collapses to an ellipsis.
    fn shown_columns(&self, sample: Option<&KubeRow>) -> Vec<usize> {
        let count = self.kind.columns().len();
        if self.detail.is_none() {
            return (0..count).collect();
        }
        let mut shown = vec![0];
        if self.kind == crate::kube_model::ResourceKind::Events {
            shown.extend([1, 2]);
        } else if let Some(tone) = sample.and_then(|row| row.tone_cell) {
            shown.push(tone);
        }
        shown.push(count - 1);
        shown.sort_unstable();
        shown.dedup();
        shown
    }

    fn render_row(
        &self,
        row: &KubeRow,
        ix: usize,
        shown: &[usize],
        total: f32,
        selected: Option<&crate::kube_model::RowKey>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let columns = self.kind.columns();
        let is_selected = selected == Some(&row.key);
        let tone = tone_color(row.tone, cx);
        let key = row.key.clone();
        h_flex()
            .id(SharedString::from(format!("kube-row-{ix}")))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_4()
            .items_center()
            .text_sm()
            .border_b_1()
            .border_color(theme.border.opacity(0.5))
            .cursor_pointer()
            .when(is_selected, |row| row.bg(theme.list_active))
            .when(!is_selected, |row| row.hover(|row| row.bg(theme.list_hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.select_row(key.clone(), window, cx);
            }))
            .children(shown.iter().filter_map(|ix| row.cells.get(*ix).map(|cell| (*ix, cell))).map(
                |(cell_ix, cell)| {
                    let width = columns.get(cell_ix).map_or(1.0, |column| column.width);
                    let is_tone = row.tone_cell == Some(cell_ix);
                    h_flex()
                        .w(relative(width / total))
                        .min_w_0()
                        .pr_2()
                        .gap(px(6.0))
                        .items_center()
                        .when(cell_ix == 0, |cell| cell.font_family(theme.mono_font_family.clone()))
                        .when(is_tone, |cell| {
                            cell.child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(tone))
                        })
                        .child(
                            div()
                                .truncate()
                                .when(cell_ix > 0 && !is_tone, |text| {
                                    text.text_color(theme.muted_foreground)
                                })
                                .child(cell.clone()),
                        )
                },
            ))
            .into_any_element()
    }
}
