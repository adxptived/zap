//! Synthetic GPUI responsiveness test. No filesystem operations.

#[cfg(windows)]
mod windows {
    use gpui::{
        div, prelude::*, px, rgb, size, uniform_list, App, Application, Bounds, Context,
        SharedString, Window, WindowBounds, WindowOptions,
    };
    use std::time::{Duration, Instant};

    struct Prototype {
        paths: Vec<SharedString>,
        stop_at: Option<Instant>,
        progress: usize,
        started: Instant,
        first_frame: bool,
    }

    impl Render for Prototype {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if !self.first_frame {
                self.first_frame = true;
                eprintln!("first_frame_ms={}", self.started.elapsed().as_millis());
            }
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .size_full()
                .bg(rgb(0x181c24))
                .text_color(rgb(0xf2f5ff))
                .child(div().text_xl().child("Zap GPUI prototype"))
                .child(
                    uniform_list(
                        "paths",
                        self.paths.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _window, _cx| {
                            range
                                .map(|ix| div().id(ix).h_6().child(this.paths[ix].clone()))
                                .collect()
                        }),
                    )
                    .flex_1(),
                )
                .child(self.stop_at.map_or_else(
                    || format!("Processed {} entries", self.progress),
                    |at| format!("Stopping… (render after {} ms)", at.elapsed().as_millis()),
                ))
                .child(
                    div()
                        .id("stop")
                        .px_3()
                        .py_2()
                        .bg(rgb(0x993333))
                        .cursor_pointer()
                        .child("Stop")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stop_at.get_or_insert_with(Instant::now);
                            cx.notify();
                        })),
                )
        }
    }

    pub fn run() {
        let started = Instant::now();
        Application::new().run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(460.), px(520.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        cx.spawn(async |view, cx| loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(150))
                                .await;
                            let keep_running = view
                                .update(cx, |this: &mut Prototype, cx| {
                                    if this.stop_at.is_some() {
                                        return false;
                                    }
                                    this.progress = (this.progress + 137).min(this.paths.len());
                                    cx.notify();
                                    this.progress < this.paths.len()
                                })
                                .unwrap_or(false);
                            if !keep_running {
                                break;
                            }
                        })
                        .detach();
                        Prototype {
                            paths: (0..10_000).map(|i| format!("path-{i}").into()).collect(),
                            stop_at: None,
                            progress: 0,
                            started,
                            first_frame: false,
                        }
                    })
                },
            )
            .expect("open GPUI prototype window");
            cx.activate(true);
        });
    }
}

fn main() {
    #[cfg(windows)]
    windows::run();
    #[cfg(not(windows))]
    eprintln!("This prototype targets the Windows GUI");
}
