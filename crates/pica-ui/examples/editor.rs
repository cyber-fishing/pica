//! Opens one `EditorView` on a Markdown file, or on a built-in sample.
//!
//! ```text
//! cargo run -p pica-ui --example editor -- [FILE.md]
//! PICA_THEME=dark|light  PICA_MODE=source|live
//! ```

use std::error::Error;
use std::path::{Path, PathBuf};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Focusable, KeyBinding, WindowBounds,
    WindowOptions, px, size,
};
use pica_editor::ProjectionPolicy;
use pica_ui::{EditorView, Theme, WorkspaceModel, components};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates the undocumented `Quit` type"
)]
mod actions_decl {
    gpui::actions!(editor_example, [Quit]);
}
use actions_decl::Quit;

const SAMPLE_HEAD: &str = r#"# Pica editor canvas

A direct-painted Markdown view. This paragraph has **bold**, *italic*, ~~struck~~ and `inline code`
text, plus a [link](https://example.com) and an ![image alt text](pic.png). Put the caret inside
a styled word to reveal its delimiters; every other block stays folded.

## Lists

- A bullet item
  - A nested bullet with **strong** text
    1. Ordered inside bullet
    2. Another ordered item
- Back at the top level

1. First
2. Second
3. Third

### Tasks

- [ ] Write the canvas
- [x] Read the architecture notes
- [ ] Ship it

## Quotes and callouts

> A block quote with *emphasis*.
>
> A second paragraph inside the same quote.

> [!NOTE] Heads up
> Callouts get their own accent bar and tint.

> [!WARNING]
> This one is amber.

## Code, math and tables

```rust
fn main() {
    println!("fenced code keeps its own surface");
}
```

$$
E = mc^2
$$

| Name  | Role     | Notes        |
| ----- | -------- | ------------ |
| Pica  | Editor   | GPUI + Rust  |
| Rope  | Buffer   | Copy-on-write |

---

## Unicode

中文段落：直接绘制的编辑器画布，支持换行、选择和光标。日本語のテキストも表示できます。
Emoji: 😀 👨‍👩‍👧 🇨🇳 and a combining mark: e\u{301} (written as e + U+0301), and mixed English 与中文。

## A very long paragraph

"#;

const LONG_SENTENCE: &str = "The quick brown fox jumps over the lazy dog while the editor wraps this line at the available width. ";

fn sample() -> String {
    let mut text = String::from(SAMPLE_HEAD);
    for _ in 0..80 {
        text.push_str(LONG_SENTENCE);
    }
    text.push_str("\n\n## Filler\n\n");
    for i in 0..2000 {
        text.push_str(&format!(
            "Filler paragraph {i}: scrolling through two thousand blocks stays cheap because only the visible ones are shaped.\n\n"
        ));
    }
    text
}

/// Opens `target` (or a generated sample) as the only document of a workspace
/// rooted at its folder. The returned guard keeps a generated sample alive.
fn open_workspace(
    target: Option<PathBuf>,
) -> Result<
    (
        WorkspaceSession,
        pica_workspace::DocumentId,
        Option<tempfile::TempDir>,
    ),
    Box<dyn Error>,
> {
    let (root, name, guard) = match target {
        Some(path) => {
            let path = path.canonicalize()?;
            let root = path
                .parent()
                .map_or_else(|| Path::new("/").to_path_buf(), Path::to_path_buf);
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .ok_or("the path has no file name")?;
            (root, name, None)
        }
        None => {
            let dir = tempfile::tempdir()?;
            std::fs::write(dir.path().join("sample.md"), sample())?;
            (dir.path().to_path_buf(), "sample.md".to_owned(), Some(dir))
        }
    };
    let mut session = WorkspaceSession::open(&root, WorkspaceConfig::default())?;
    let path = session.resolve(&name)?;
    let doc = session.open_document(&path)?;
    Ok((session, doc, guard))
}

/// Prints the view's frame counters twice a second when `PICA_TRACE` is set.
fn trace_frames(window: AnyWindowHandle, view: Entity<EditorView>, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let stats = window.update(cx, |_, window, cx| (view.read(cx).stats(), window.bounds()));
            match stats {
                Ok((stats, bounds)) => eprintln!("frame: {stats:?} window: {bounds:?}"),
                Err(_) => break,
            }
        }
    })
    .detach();
}

fn main() -> Result<(), Box<dyn Error>> {
    let (session, doc, _guard) = open_workspace(std::env::args_os().nth(1).map(PathBuf::from))?;
    let dark = std::env::var("PICA_THEME").is_ok_and(|v| v.eq_ignore_ascii_case("dark"));
    let source = std::env::var("PICA_MODE").is_ok_and(|v| v.eq_ignore_ascii_case("source"));

    components::application().run(move |cx: &mut App| {
        components::init(cx);
        if dark { Theme::dark() } else { Theme::light() }.install(cx);
        pica_ui::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let model = cx.new(|_| WorkspaceModel::new(session));
        let bounds = Bounds::centered(None, size(px(1000.0), px(780.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let opened = components::open_window(options, cx, |window, cx| {
            let view = EditorView::open(&model, doc, window, cx).unwrap_or_else(|error| {
                eprintln!("cannot open the document: {error}");
                std::process::exit(1);
            });
            if source {
                view.update(cx, |view, cx| {
                    view.set_projection(ProjectionPolicy::RawSource, cx)
                });
            }
            window.focus(&view.focus_handle(cx), cx);
            cx.subscribe(&view, |_, event: &pica_ui::EditorEvent, _| {
                if let pica_ui::EditorEvent::LinkActivated { destination } = event {
                    eprintln!("link activated: {destination}");
                }
            })
            .detach();
            view
        });
        match opened {
            Ok((window, view)) => {
                if std::env::var_os("PICA_TRACE").is_some() {
                    trace_frames(window, view, cx);
                }
            }
            Err(error) => {
                eprintln!("cannot open a window: {error}");
                cx.quit();
            }
        }
        cx.activate(true);
    });
    Ok(())
}
