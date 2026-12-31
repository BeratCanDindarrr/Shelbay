use crate::{Native, button, unity_mcp::Extra};
use gpui::{Context, div, prelude::*, px, rgb};
use serde_json::{Value, json};

#[derive(Default, Clone, PartialEq)]
pub struct Level {
    parent: Option<i64>,
    cursor: usize,
    title: String,
}

#[derive(Default)]
pub struct Page {
    level: Level,
    back: Vec<Level>,
    pub data: Value,
    pub selected: Option<usize>,
    pub error: String,
}

impl Page {
    pub fn request(&self) -> Extra {
        Extra::Hierarchy {
            parent: self.level.parent,
            cursor: self.level.cursor,
        }
    }
    pub fn clear(&mut self) {
        self.selected = None;
        self.data = Value::Null;
        self.error.clear();
    }
    pub fn context(&self, scene: &Value) -> Result<String, String> {
        let items = self.data["items"]
            .as_array()
            .ok_or("Önce Hierarchy’yi yükle")?;
        let mut lines = vec![format!(
            "@hierarchy · {} · {} / {}",
            scene["path"]
                .as_str()
                .or_else(|| scene["name"].as_str())
                .unwrap_or("Sahne"),
            self.level.title,
            self.level.cursor
        )];
        let item = self
            .selected
            .and_then(|i| items.get(i))
            .ok_or("Önce Hierarchy’de bir nesne seç")?;
        let row = json!({"path":item["path"], "id":item["instanceID"], "components":item["componentTypes"], "active":item["activeInHierarchy"], "children":item["childCount"]});
        lines.push(row.to_string());
        let mut text = lines.join("\n");
        if text.chars().count() > 3500 {
            text = text.chars().take(3450).collect();
            text.push_str("\n… Bağlam kısaltıldı");
        }
        Ok(text)
    }
}

fn navigate(s: &mut Native, level: Level, cx: &mut Context<Native>) {
    if s.console.can_query() && s.console.fresh(&s.project()) {
        let page = &mut s.console.page;
        if level.parent != page.level.parent {
            if level.parent.is_none() {
                page.back.clear();
            } else if page.back.last() == Some(&level) {
                page.back.pop();
            } else {
                page.back.push(page.level.clone());
            }
        }
        page.level = level;
        s.load_hierarchy(cx);
    }
}

pub fn panel(s: &Native, cx: &mut Context<Native>) -> gpui::Div {
    let page = &s.console.page;
    if !page.data.is_null() && !s.console.fresh(&s.project()) {
        return div()
            .p_2()
            .text_color(rgb(0xe5bd82))
            .child("Hierarchy güncel değil · Yenile");
    }
    let data = &page.data;
    let mut bar = div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .flex_none()
        .child(
            button("hier-root", "Kök", false)
                .on_click(cx.listener(|s, _, _, cx| navigate(s, Level::default(), cx))),
        );
    if let Some(parent) = page.back.last().cloned() {
        bar = bar.child(
            button("hier-back", "↑ Üst", false)
                .on_click(cx.listener(move |s, _, _, cx| navigate(s, parent.clone(), cx))),
        );
    }
    let scene = &s.console.state["scene"];
    let title = scene["path"]
        .as_str()
        .or_else(|| scene["name"].as_str())
        .unwrap_or("Unity");
    let mut list = div().id("hier-list").flex_1().min_h_0().overflow_y_scroll();
    let items = data["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    bar = bar.child(div().flex_1().truncate().child(format!(
        "{} · {}   {} / {}",
        title,
        page.level.title,
        page.level.cursor + items.len(),
        data["total"].as_u64().unwrap_or(0)
    )));
    for (id, txt, cursor) in [
        ("hier-prev", "‹", page.level.cursor.checked_sub(50)),
        (
            "hier-next",
            "›",
            data["next_cursor"].as_str().and_then(|v| v.parse().ok()),
        ),
    ] {
        if let Some(cursor) = cursor {
            let level = Level {
                cursor,
                ..page.level.clone()
            };
            bar = bar.child(
                button(id, txt, false)
                    .on_click(cx.listener(move |s, _, _, cx| navigate(s, level.clone(), cx))),
            );
        }
    }
    if page.selected.and_then(|i| items.get(i)).is_some() {
        bar = bar.child(
            button("hier-job", "Seçimi ajana yaz", false).on_click(cx.listener(|s, _, _, cx| {
                match s.unity_context("@hierarchy") {
                    Ok(text) => s.new_job(text, String::new(), cx),
                    Err(e) => {
                        s.status = e;
                        cx.notify();
                    }
                }
            })),
        );
    } else if items.is_empty() {
        let msg = if !page.error.is_empty() {
            page.error.as_str()
        } else if data.is_null() {
            "Hierarchy için MCP bağlantısını kontrol et ve Yenile’ye bas."
        } else {
            "Bu düzeyde nesne yok."
        };
        list = list.child(div().p_2().text_color(rgb(0xd9af7e)).child(msg.to_string()));
    }
    for (i, item) in items.iter().enumerate() {
        let obj = item["name"].as_str().unwrap_or("?");
        let children = item["childCount"].as_u64().unwrap_or(0);
        let mut row = div().flex().px_2().items_center().gap_1().h(px(26.));
        if children > 0
            && let Some(parent) = item["instanceID"].as_i64()
        {
            let level = Level {
                parent: Some(parent),
                cursor: 0,
                title: item["path"].as_str().unwrap_or(obj).to_owned(),
            };
            row = row.child(
                button(("hier-expand", i), format!("› {children}"), false)
                    .on_click(cx.listener(move |s, _, _, cx| navigate(s, level.clone(), cx))),
            );
        }
        let components = item["componentTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        row = row.child(
            button(
                ("hier-object", i),
                format!("{obj}    ·    {components}"),
                page.selected == Some(i),
            )
            .flex_1()
            .truncate()
            .when(item["activeInHierarchy"] == false, |d| {
                d.text_color(rgb(0x929ca5))
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                if !s.console.fresh(&s.project()) {
                    return;
                }
                let p = &mut s.console.page;
                p.selected = (p.selected != Some(i)).then_some(i);
                cx.notify();
            })),
        );
        list = list.child(row);
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(bar)
        .child(list)
}

#[test]
fn hierarchy_context_is_scoped_to_selection() {
    let mut p = Page {
        data: json!({"items":[{"path":"Root/A","instanceID":-45},{"path":"Root/B","instanceID":54}]}),
        ..Default::default()
    };
    assert!(p.context(&Value::Null).is_err());
    p.selected = Some(0);
    let text = p.context(&json!({"name":"Level"})).unwrap();
    assert!(text.contains("Root/A") && text.contains("-45") && !text.contains("Root/B"));
}
