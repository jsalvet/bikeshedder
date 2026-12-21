//! Opening the review the user chose, after getting a clone of its project if there is none.

use super::{ReviewPicker, Spot};
use crate::cli::Target;
use crate::forge::Forge;
use crate::forge::source::{Renamed, ReviewSource};
use crate::ui::settings::projects::choose_folder;
use crate::{instance, projects, session};
use gpui::{App, Context, SharedString, Window};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// What became of the review the user chose.
pub(super) enum Chosen {
    Opening(SharedString),
    /// Its project is being cloned, which can take minutes.
    Cloning(Target, #[allow(dead_code)] StopClone),
    /// There is no local clone that the app knows of: whether to make one. With what was wrong
    /// with the one the user chose instead.
    AskToClone(Target, Arc<dyn Forge>, Option<SharedString>),
}

/// Stops a clone under way when dropped: the user went back to the list or closed the window. Waits
/// a moment for it, so that it can still clean up if the app quits now.
pub(super) struct StopClone {
    stop: Arc<AtomicBool>,
    /// Closes once the clone is over.
    over: mpsc::Receiver<()>,
}

impl Drop for StopClone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.over.recv_timeout(Duration::from_millis(300));
    }
}

impl ReviewPicker {
    /// Open a review as `bs <url>` does, or come to its window if it is open.
    pub(super) fn choose(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.moved_to = Some(Spot::Review(target.clone()));
        self.open_error = None;
        self.chosen = Some(Chosen::Opening(
            format!("Opening {}{}…", target.project, target.label()).into(),
        ));
        let forge = self.source.connect(&target);
        let cwd = self.cwd.clone();
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let t = target.clone();
            let (focused, clone) = cx
                .background_executor()
                .spawn(async move {
                    let focused = instance::focus(&instance::address(&t.key()));
                    (
                        focused,
                        if focused {
                            None
                        } else {
                            session::use_known_clone(&t, &cwd)
                        },
                    )
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| match clone {
                _ if focused => window.remove_window(),
                Some(clone) => p.open_window(target, forge, clone, window, cx),
                None => {
                    p.chosen = Some(Chosen::AskToClone(target, forge, None));
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn open_window(
        &self,
        target: Target,
        forge: Arc<dyn Forge>,
        clone: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) {
        let open = self.open_review.clone();
        open(target, forge, clone, window, cx);
    }

    pub(super) fn clone_and_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chosen::AskToClone(target, forge, _)) = self.chosen.take() else {
            return;
        };
        let (stop, (running, over)) = (Arc::new(AtomicBool::new(false)), mpsc::channel());
        let stops = StopClone {
            stop: stop.clone(),
            over,
        };
        self.chosen = Some(Chosen::Cloning(target.clone(), stops));
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let (t, f) = (target.clone(), forge.clone());
            let clone = cx
                .background_executor()
                .spawn(async move {
                    let _running: mpsc::Sender<()> = running;
                    let clone = session::clone_project(&t, f.as_ref(), &stop)?;
                    anyhow::Ok((clone, focus_if_open(&t)))
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| match clone {
                Ok((_, true)) => window.remove_window(),
                Ok((clone, false)) => p.open_window(target, forge, clone, window, cx),
                Err(e) => p.open_failed(format!("Could not clone {}: {e:#}", target.project), cx),
            });
        }));
        cx.notify();
    }

    /// Open the review with a clone that the user has somewhere else.
    pub(super) fn choose_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Chosen::AskToClone(target, forge, _)) = &self.chosen else {
            return;
        };
        let (target, forge) = (target.clone(), forge.clone());
        let source = self.source.clone();
        let folder = choose_folder("Choose", cx);
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let folder = folder.await;
            let Some(folder) = folder.transpose() else {
                return;
            };
            let (t, f) = (target.clone(), forge.clone());
            let clone = cx
                .background_executor()
                .spawn(async move {
                    let (t, f, clone) = add_clone_for(t, f, &folder?, source.as_ref())?;
                    let focused = focus_if_open(&t);
                    anyhow::Ok((t, f, clone, focused))
                })
                .await;
            let _ = this.update_in(cx, |p, window, cx| {
                // Unless they went back to the list meanwhile.
                if !matches!(p.chosen, Some(Chosen::AskToClone(..))) {
                    return;
                }
                match clone {
                    Ok((.., true)) => window.remove_window(),
                    Ok((target, forge, clone, false)) => {
                        p.chosen = Some(Chosen::Opening(
                            format!("Opening {}{}…", target.project, target.label()).into(),
                        ));
                        p.open_window(target, forge, clone, window, cx)
                    }
                    Err(e) => {
                        p.chosen = Some(Chosen::AskToClone(
                            target,
                            forge,
                            Some(format!("{e:#}.").into()),
                        ))
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Back to the list, saying why the review didn't open.
    pub fn open_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.chosen = None;
        self.open_error = Some(error.into());
        cx.notify();
    }
}

/// Bring the review's window to the front if it has one, and return whether it does. It may have got
/// one while its clone was made or chosen, which can take minutes, and a second window would take
/// the first one's place.
fn focus_if_open(target: &Target) -> bool {
    instance::focus(&instance::address(&target.key()))
}

/// Use the clone at `folder` or in it for a review. If the project was renamed since it was cloned,
/// the review goes by the name that the clone has. Blocks.
fn add_clone_for(
    target: Target,
    forge: Arc<dyn Forge>,
    folder: &Path,
    source: &dyn ReviewSource,
) -> anyhow::Result<(Target, Arc<dyn Forge>, PathBuf)> {
    let error = match projects::add_for(&target, folder) {
        Ok(clone) => return Ok((target, forge, clone)),
        Err(e) => e,
    };
    let names = projects::names_at(folder, &target.host);
    let renamed = source.renamed(target.kind, &target.host, &names);
    let is_it = |r: &Renamed| r.new.eq_ignore_ascii_case(&target.project);
    let Some(renamed) = renamed.into_iter().find(is_it) else {
        return Err(error);
    };
    let target = Target {
        project: renamed.old,
        ..target
    };
    let clone = projects::add_for(&target, folder)?;
    let forge = source.connect(&target);
    Ok((target, forge, clone))
}
