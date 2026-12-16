//! GUI tests: the real app, driven headlessly through its accessibility
//! tree (widgets found by their text or hover text, as a person would), no
//! GPU or display needed. Each covers a problem a unit test would miss.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use firstlook_app::FirstLookApp;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

/// A fresh folder for one test's files.
fn scratch(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("firstlook-gui-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn app(paths: Vec<PathBuf>) -> Harness<'static, FirstLookApp> {
    // Overview tiles go to a cache of this run, not the user's.
    static CACHE: std::sync::Once = std::sync::Once::new();
    CACHE.call_once(|| {
        // SAFETY: set once, before any app (and its tile threads) starts.
        unsafe { std::env::set_var("FIRSTLOOK_CACHE_DIR", scratch("disk-cache")) }
    });
    Harness::builder()
        .with_size([1600.0, 900.0])
        // Icon buttons are named by their hover text; some sliders and
        // drag values are not named yet.
        .with_accessibility_check(false)
        .build_eframe(move |cc| FirstLookApp::new(cc, paths))
}

/// Step the app (its file reads run on other threads) until `done`.
fn wait(
    h: &mut Harness<'_, FirstLookApp>,
    what: &str,
    done: impl Fn(&Harness<'_, FirstLookApp>) -> bool,
) {
    let start = Instant::now();
    while !done(h) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}; notices: {:?}",
            h.state().notice_texts()
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    // Let the frame settle (layouts that need a second pass).
    for _ in 0..3 {
        h.step();
    }
}

fn has(h: &Harness<'_, FirstLookApp>, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

/// The focused pane's Python has `text` (it has become that kind of pane).
fn code_has(h: &Harness<'_, FirstLookApp>, text: &str) -> bool {
    h.state()
        .python_for_focused()
        .is_ok_and(|c| c.contains(text))
}

#[test]
fn a_long_file_name_keeps_the_close_button_and_the_panel_width() {
    let dir = scratch("long-name");
    let name = "ITP_ML_Deepening_Nz256_ITP63_mom_true_buoy_true_coupled_ri_3D_with_a_long_tail.nc";
    let path = dir.join(name);
    std::fs::copy(data("cf_basic.nc"), &path).unwrap();
    let mut h = app(vec![path]);
    wait(&mut h, "the file to open", |h| has(h, name));
    // The pane opens too: its layout settles once it is drawn.
    wait(&mut h, "the pane", |h| has(h, "Close this pane"));
    let header = h.get_by_label(name).rect();
    let close = h.get_by_label("Close this file").rect();
    assert!(
        header.max.x <= close.min.x + 0.5,
        "the name ({header:?}) runs under the close button ({close:?})"
    );
    // The Data panel keeps its width (it once grew to fit the name).
    assert!(close.max.x < 320.0, "the Data panel widened: {close:?}");
    // The app holds the file open (Windows will not delete it until closed).
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_derived_formula_offers_accuracy_for_derivatives_and_is_created() {
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the variable", |h| {
        h.query_by(|n| {
            n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("sst  ("))
        })
        .is_some()
    });
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("sst  (")))
        .click();
    h.step();
    h.get_by_label("+ Derive").click();
    wait(&mut h, "the Derive dialog", |h| has(h, "Create and plot"));
    // No presets: the formula box, starting from the variable.
    assert!(!has(&h, "Presets"));
    assert!(!has(&h, "4th order"), "accuracy shown without a derivative");
    let formula = |h: &Harness<'_, FirstLookApp>| {
        h.get_by(|n| {
            n.role() == Role::MultilineTextInput
                || (n.role() == Role::TextInput && n.value().as_deref() == Some("sst"))
        })
        .accesskit_node()
        .id()
    };
    let id = formula(&h);
    let node = h.get_by(|n| n.id() == id);
    node.focus();
    h.step();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.step();
    h.get_by(|n| n.id() == id).type_text("ddx(sst)");
    wait(&mut h, "the accuracy choice", |h| has(h, "4th order"));
    // The dimensions x, y, z and t stand for, guessed from the axes.
    for guess in ["auto: lon", "auto: lat", "auto: none", "auto: time"] {
        assert!(
            h.query_all_by_value(guess).next().is_some(),
            "no {guess} among the dimensions"
        );
    }
    h.get_by_label("4th order").click();
    h.step();
    h.get_by_label("Create and plot").click();
    wait(&mut h, "the new variable", |h| {
        h.query_by(|n| {
            n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("∂ ddx_sst  ("))
        })
        .is_some()
    });
    assert!(!has(&h, "Create and plot"), "the dialog stays open");
}

#[test]
fn saving_works_without_a_system_file_dialog() {
    // SAFETY: no other test in this binary reads this variable, and none
    // reads the environment while this one sets it.
    unsafe { std::env::set_var("FIRSTLOOK_FILE_DIALOG", "builtin") };
    let dir = scratch("save");
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::E);
    wait(&mut h, "the Export dialog", |h| has(h, "Data"));
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Data"))
        .click();
    wait(&mut h, "the data options", |h| has(h, "CSV"));
    h.get_by_label("Save…").click();
    // FirstLook's own browser, saying why.
    wait(&mut h, "the file browser", |h| {
        h.query_by_label_contains("system file dialog is not available")
            .is_some()
            && h.query_all_by_value("firstlook.csv").next().is_some()
    });
    let target = dir.join("sst.csv");
    let field = h
        .get_by(|n| n.role() == Role::TextInput && n.value().as_deref() == Some("firstlook.csv"))
        .accesskit_node()
        .id();
    h.get_by(|n| n.id() == field).focus();
    h.step();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.step();
    h.get_by(|n| n.id() == field)
        .type_text(&target.display().to_string());
    h.step();
    h.get_by(|n| n.role() == Role::Button && n.label().as_deref() == Some("Save"))
        .click();
    wait(&mut h, "the file to be written", |_| file_done(&target));
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(text.lines().count() > 10, "{text}");
    assert!(!has(&h, "Save"), "the browser stays open");
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

fn file_done(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.len() > 0)
}

#[test]
fn a_grid_without_geography_can_be_sliced_as_a_shell() {
    let mut h = app(vec![data("wrapped_box.nc")]);
    wait(&mut h, "the pane", |h| has(h, "Close this pane"));
    h.get_by_label_contains("The field on a globe").click();
    wait(&mut h, "the z level choice", |h| {
        h.query_by_label_contains("All z levels (shell)").is_some()
    });
    h.get_by_label_contains("All z levels (shell)").click();
    wait(&mut h, "the shell controls", |h| {
        h.query_by_label_contains("Cut a wedge").is_some()
    });
}

/// Run Python `code` (with netCDF4) when this machine has it; `None` if not.
fn run_python(code: &str, dir: &Path) -> Option<std::process::Output> {
    let ok = std::process::Command::new("python3")
        .args(["-c", "import netCDF4, numpy, matplotlib, cmocean"])
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        return None;
    }
    let script = dir.join("pane.py");
    std::fs::write(&script, code).unwrap();
    Some(
        std::process::Command::new("python3")
            .arg(&script)
            .env("MPLBACKEND", "Agg")
            .output()
            .unwrap(),
    )
}

fn check_python(h: &Harness<'_, FirstLookApp>, dir: &Path, expect: &[&str]) {
    let code = h.state().python_for_focused().unwrap();
    if std::env::var("SHOW_PY").is_ok() {
        eprintln!("-----\n{code}");
    }
    for e in expect {
        assert!(code.contains(e), "missing {e:?} in\n{code}");
    }
    if let Some(out) = run_python(&code, dir) {
        assert!(
            out.status.success(),
            "the code failed:\n{code}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn copy_as_python_reads_what_each_pane_shows() {
    let dir = scratch("python");
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    // A map: the variable at its time step.
    check_python(
        &h,
        &dir,
        &[
            "netCDF4.Dataset(",
            "variables[\"sst\"]",
            "[0, :, :]",
            "time = 2000-01-01",
        ],
    );
    // The button at the top of the pane copies it.
    h.get_by_label_contains("Copy as Python").click();
    wait(&mut h, "the copied notice", |h| {
        h.state()
            .notice_texts()
            .iter()
            .any(|t| t.starts_with("Python code copied"))
    });
    // A variable in a group, as a line plot along depth.
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("temp  (")))
        .click();
    let volume = "The 3-D field as a volume";
    wait(&mut h, "temp's map", |h| {
        h.query_by_label_contains(volume).is_some()
    });
    h.get_by_label_contains("as a 1-D profile in this pane")
        .click();
    wait(&mut h, "the line plot", |h| code_has(h, "ax.plot("));
    check_python(
        &h,
        &dir,
        &["groups[\"ocean\"].variables[\"temp\"]", "ax.plot("],
    );
    // The same as a volume.
    h.get_by_label_contains(volume).click();
    wait(&mut h, "the volume", |h| code_has(h, "mean(axis="));
    check_python(&h, &dir, &["[:, :, :]", "mean(axis="]);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn python_series_match_what_firstlook_computed() {
    use firstlook_app::Action;
    let dir = scratch("python-series");
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    let map = h.state().focused_id().unwrap();
    // A point, a box and a polygon on the sst map (lon 36 × lat 18 cells).
    h.state_mut().act(Action::Pick {
        pane: map,
        ix: 20,
        iy: 11,
    });
    h.state_mut().act(Action::Area {
        pane: map,
        x: (10, 20),
        y: (3, 9),
    });
    h.state_mut().act(Action::AreaPolygon {
        pane: map,
        poly: vec![[5.0, 2.0], [15.0, 3.0], [9.0, 12.0]],
    });
    let line = |h: &Harness<'_, FirstLookApp>| {
        h.state()
            .pane_ids()
            .into_iter()
            .find(|&p| h.state().series_values(p).len() == 3)
    };
    wait(&mut h, "the three series", |h| {
        line(h).is_some_and(|p| h.state().series_values(p).iter().all(Option::is_some))
    });
    let p = line(&h).unwrap();
    let want: Vec<Vec<f32>> = h
        .state()
        .series_values(p)
        .into_iter()
        .map(Option::unwrap)
        .collect();
    let code = h.state().python_for_pane(p).unwrap();
    assert!(code.contains("np.ma.average"), "{code}");
    if std::env::var("SHOW_PY").is_ok() {
        eprintln!("-----\n{code}");
    }
    let code = format!(
        "{code}\nimport json\nprint(json.dumps([[float(v) for v in np.ma.filled(np.ma.asarray(s, dtype=float), np.nan)] for s in (s1, s2, s3)]))\n"
    );
    let Some(out) = run_python(&code, &dir) else {
        return;
    };
    assert!(
        out.status.success(),
        "{code}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let got: Vec<Vec<f64>> = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    for (k, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g.len(), w.len(), "series {}", k + 1);
        for (a, b) in g.iter().zip(w) {
            assert!(
                (a - *b as f64).abs() <= 1e-4 * a.abs().max(1.0),
                "series {}: Python {g:?} vs FirstLook {w:?}\n{code}",
                k + 1
            );
        }
    }
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn python_computes_derived_variables_as_firstlook_does() {
    use firstlook_app::Action;
    let dir = scratch("python-derived");
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    let first = h.state().focused_id().unwrap();
    h.state_mut()
        .define_formula("ddx(sst) * 1e6 + sst - mean(sst, time)")
        .unwrap();
    wait(&mut h, "the derived map", |h| {
        h.state().focused_id().is_some_and(|p| p != first)
    });
    let map = h.state().focused_id().unwrap();
    // A point and a box of the derived variable: two series.
    h.state_mut().act(Action::Pick {
        pane: map,
        ix: 20,
        iy: 11,
    });
    h.state_mut().act(Action::Area {
        pane: map,
        x: (10, 20),
        y: (3, 9),
    });
    let line = |h: &Harness<'_, FirstLookApp>| {
        h.state()
            .pane_ids()
            .into_iter()
            .find(|&p| h.state().series_values(p).len() == 2)
    };
    wait(&mut h, "the two series", |h| {
        line(h).is_some_and(|p| h.state().series_values(p).iter().all(Option::is_some))
    });
    let p = line(&h).unwrap();
    let want: Vec<Vec<f32>> = h
        .state()
        .series_values(p)
        .into_iter()
        .map(Option::unwrap)
        .collect();
    // The button fetches the derived variable's code in the background.
    h.state_mut().act(Action::CopyPython(map));
    wait(&mut h, "the copied notice", |h| {
        h.state()
            .notice_texts()
            .iter()
            .any(|t| t.starts_with("Python code copied"))
    });
    // The map's script runs too.
    let map_code = h.state().python_for_pane(map).unwrap();
    assert!(map_code.contains("class FirstLook"), "{map_code}");
    assert!(
        map_code.contains("fl = FirstLook(ds, grid, time=0, acc=2)"),
        "{map_code}"
    );
    let code = h.state().python_for_pane(p).unwrap();
    assert!(code.contains("def _fornberg"), "{code}");
    if std::env::var("SHOW_PY").is_ok() {
        eprintln!("-----\n{map_code}\n-----\n{code}");
    }
    if run_python(&map_code, &dir).is_some_and(|o| !o.status.success()) {
        let o = run_python(&map_code, &dir).unwrap();
        panic!("{map_code}\n{}", String::from_utf8_lossy(&o.stderr));
    }
    let code = format!(
        "{code}\nimport json\nprint(json.dumps([[float(v) for v in np.ma.filled(np.ma.asarray(s, dtype=float), np.nan)] for s in (s1, s2)]))\n"
    );
    let Some(out) = run_python(&code, &dir) else {
        return;
    };
    assert!(
        out.status.success(),
        "{code}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let got: Vec<Vec<f64>> = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    for (k, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g.len(), w.len(), "series {}", k + 1);
        for (a, b) in g.iter().zip(w) {
            assert!(
                (a - *b as f64).abs() <= 1e-4 * a.abs().max(1.0),
                "series {}: Python {g:?} vs FirstLook {w:?}\n{code}",
                k + 1
            );
        }
    }
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_planet_radius_is_set_on_the_globe_and_derived_values_follow() {
    use firstlook_app::{Action, PlotAs};
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    let first = h.state().focused_id().unwrap();
    // A flat map: no radius to set.
    assert!(!has(&h, "Planet radius"));
    h.state_mut().define_formula("ddx(sst)").unwrap();
    wait(&mut h, "the derived map", |h| {
        h.state().focused_id().is_some_and(|p| p != first)
    });
    let map = h.state().focused_id().unwrap();
    h.state_mut().act(Action::Pick {
        pane: map,
        ix: 20,
        iy: 11,
    });
    let line = |h: &Harness<'_, FirstLookApp>| {
        h.state()
            .pane_ids()
            .into_iter()
            .find(|&p| h.state().series_values(p).len() == 1)
    };
    let values = |h: &Harness<'_, FirstLookApp>| {
        line(h).and_then(|p| h.state().series_values(p).into_iter().next().flatten())
    };
    wait(&mut h, "the series", |h| values(h).is_some());
    let earth = values(&h).unwrap();
    h.state_mut().act(Action::Focus(map));
    h.state_mut().act(Action::PlotAs(map, PlotAs::Globe));
    wait(&mut h, "the radius field", |h| has(h, "Planet radius"));
    let dataset = h.state().first_dataset().unwrap();
    h.state_mut().act(Action::SetRadius {
        dataset,
        radius: 3_389_500.0,
    });
    wait(&mut h, "the series at the new radius", |h| {
        values(h).is_some_and(|v| v != earth)
    });
    let mars = values(&h).unwrap();
    let (e, m) = earth
        .iter()
        .zip(&mars)
        .find(|(e, _)| e.is_finite() && e.abs() > 1e-12)
        .unwrap();
    let k = (m / e) as f64;
    assert!((k - 6_371_229.0 / 3_389_500.0).abs() < 1e-3, "{k}");
    // The Earth button goes back.
    assert!(has(&h, "Earth"));
}

#[test]
fn removing_then_defining_a_name_again_shows_the_new_values() {
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map", |h| h.state().focused_id().is_some());
    let first = h.state().focused_id().unwrap();
    let p1 = h.state_mut().define_formula("x = sst * 2").unwrap();
    wait(&mut h, "the derived map", |h| {
        h.state().focused_id().is_some_and(|p| p != first)
    });
    let pane = h.state().focused_id().unwrap();
    let tile = |h: &mut Harness<'_, FirstLookApp>, p| h.state_mut().overview_tile(p);
    let start = Instant::now();
    while tile(&mut h, pane).is_none() {
        assert!(start.elapsed() < Duration::from_secs(30), "no tile");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let a = tile(&mut h, pane).unwrap();
    h.state_mut().remove_derived_now(&p1).unwrap();
    for _ in 0..5 {
        h.step();
    }
    let p2 = h.state_mut().define_formula("x = sst * 3").unwrap();
    assert_eq!(p1, p2);
    wait(&mut h, "the new map", |h| {
        h.state()
            .focused_id()
            .is_some_and(|p| p != pane && p != first)
    });
    let pane2 = h.state().focused_id().unwrap();
    let start = Instant::now();
    while tile(&mut h, pane2).is_none() {
        assert!(start.elapsed() < Duration::from_secs(30), "no new tile");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let b = tile(&mut h, pane2).unwrap();
    let (i, va) = a
        .iter()
        .enumerate()
        .find(|(_, v)| v.is_finite() && **v != 0.0)
        .unwrap();
    assert!(
        (b[i] / va - 1.5).abs() < 1e-4,
        "old values shown: {} then {}",
        va,
        b[i]
    );
}

/// A click with the mouse at `at`.
fn click_at(h: &mut Harness<'_, FirstLookApp>, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    for _ in 0..3 {
        h.step();
    }
}

#[test]
fn a_click_plots_a_time_series_only_with_the_point_tool() {
    let mut h = app(vec![data("cf_basic.nc")]);
    wait(&mut h, "the map pane", |h| has(h, "Close this pane"));
    let map = h.state().focused_id().unwrap();
    wait(&mut h, "the map drawn", |h| {
        h.state().map_rect(map).is_some()
    });
    let r = h.state().map_rect(map).unwrap();
    let panes = h.state().pane_ids().len();
    // The pan tool (the default): a click on the map plots nothing.
    click_at(&mut h, r.center());
    assert_eq!(
        h.state().pane_ids().len(),
        panes,
        "a click with the pan tool plotted"
    );
    // The point tool, second in the strip in the map's corner.
    click_at(&mut h, r.left_top() + egui::vec2(26.0, 54.0));
    click_at(&mut h, r.center());
    wait(&mut h, "the time series", |h| {
        h.state()
            .pane_ids()
            .into_iter()
            .any(|p| h.state().series_values(p).len() == 1)
    });
}

#[test]
fn a_mesh_pane_plots_a_time_series_only_with_the_point_tool() {
    let mut h = app(vec![data("meshes/mpas_hex.nc")]);
    wait(&mut h, "the mesh pane", |h| {
        h.state()
            .focused_id()
            .is_some_and(|p| h.state().map_rect(p).is_some())
    });
    let mesh = h.state().focused_id().unwrap();
    // Cells drawn (the mesh's geometry and values loaded).
    for _ in 0..200 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = h.state().map_rect(mesh).unwrap();
    let panes = h.state().pane_ids().len();
    click_at(&mut h, r.center());
    assert_eq!(
        h.state().pane_ids().len(),
        panes,
        "a click with the pan tool plotted"
    );
    click_at(&mut h, r.left_top() + egui::vec2(26.0, 54.0));
    click_at(&mut h, r.center());
    wait(&mut h, "the time series", |h| {
        h.state()
            .pane_ids()
            .into_iter()
            .any(|p| h.state().series_values(p).len() == 1)
    });
}

fn drag(h: &mut Harness<'_, FirstLookApp>, from: egui::Pos2, to: egui::Pos2) {
    let button = |h: &mut Harness<'_, FirstLookApp>, pos, pressed| {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    };
    h.event(egui::Event::PointerMoved(from));
    h.step();
    button(h, from, true);
    for k in 1..=10 {
        h.event(egui::Event::PointerMoved(
            from + (to - from) * (k as f32 / 10.0),
        ));
        h.step();
    }
    button(h, to, false);
    for _ in 0..3 {
        h.step();
    }
}

#[test]
fn mesh_boxes_average_cells_and_lines_take_sections() {
    let mut h = app(vec![data("meshes/mpas_hex.nc")]);
    wait(&mut h, "the mesh pane", |h| {
        h.state()
            .focused_id()
            .is_some_and(|p| h.state().map_rect(p).is_some())
    });
    let mesh = h.state().focused_id().unwrap();
    for _ in 0..200 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = h.state().map_rect(mesh).unwrap();
    let c = r.center();
    // The box tool (third in the strip): a drag averages the cells inside.
    click_at(&mut h, r.left_top() + egui::vec2(26.0, 82.0));
    drag(
        &mut h,
        c - egui::vec2(60.0, 40.0),
        c + egui::vec2(60.0, 40.0),
    );
    wait(&mut h, "the box mean", |h| {
        h.state().pane_ids().into_iter().any(|p| {
            let v = h.state().series_values(p);
            v.len() == 1
                && v[0]
                    .as_ref()
                    .is_some_and(|s| s.iter().any(|x| x.is_finite()))
        })
    });
    let panes = h.state().pane_ids().len();
    // The line tool (fifth): a section in a new pane.
    click_at(&mut h, r.left_top() + egui::vec2(26.0, 138.0));
    let r = h.state().map_rect(mesh).unwrap();
    let c = r.center();
    drag(
        &mut h,
        c - egui::vec2(r.width() * 0.3, 0.0),
        c + egui::vec2(r.width() * 0.3, 0.0),
    );
    wait(&mut h, "the section pane", |h| {
        h.state().pane_ids().len() > panes
    });
}

/// A tree row's button whose label starts with `start`.
fn row_starting(h: &Harness<'_, FirstLookApp>, start: &str) -> bool {
    h.query_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(start)))
        .is_some()
}

#[test]
fn a_derived_variable_is_saved_to_a_new_file_from_the_data_panel() {
    let dir = scratch("save-derived");
    let path = dir.join("cf_basic.nc");
    std::fs::copy(data("cf_basic.nc"), &path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut h = app(vec![path.clone()]);
    wait(&mut h, "the file and its map", |h| {
        h.state().first_dataset().is_some() && h.state().focused_id().is_some()
    });
    let p = h
        .state_mut()
        .define_formula("doubled = sst * 2")
        .unwrap_or_else(|e| panic!("{e}; notices: {:?}", h.state().notice_texts()));
    assert_eq!(p, "/doubled");
    wait(&mut h, "the derived variable in the tree", |h| {
        row_starting(h, "∂ doubled")
    });
    // Right-click it: the menu offers to save it to a new file.
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with("∂ doubled")))
        .click_secondary();
    // (The details below the tree have the same button: the menu's is last.)
    wait(&mut h, "the context menu", |h| {
        h.query_all_by_label("Save to new file…").count() == 2
    });
    h.query_all_by_label("Save to new file…")
        .last()
        .unwrap()
        .click();
    wait(&mut h, "the dialog", |h| {
        has(h, "Save to new file") && has(h, "Save")
    });
    // It proposes a file next to the data, and opens it afterwards if asked.
    let dest = dir.join("cf_basic_doubled.nc");
    assert!(
        h.query_all_by(|n| n.value().as_deref() == Some(&*dest.display().to_string()))
            .next()
            .is_some(),
        "the proposed file"
    );
    h.get_by_label("Open the new file when saved").click();
    h.run();
    h.get_by_label("Save").click();
    wait(&mut h, "the new file, opened", |h| {
        dest.exists()
            && h.query_by(|n| n.label().is_some_and(|l| l.contains("cf_basic_doubled.nc")))
                .is_some()
    });
    drop(h);
    // The data file is unchanged; the new one holds the values.
    assert!(std::fs::read(&path).unwrap() == before);
    let src = firstlook_core::open::open_path(&dest).unwrap();
    let v = src.metadata().variable("/doubled").unwrap().clone();
    assert!(v.attr_str("firstlook_derivation").is_some());
    assert!(src.metadata().variable("/lat").is_some());
    drop(src);
    let _ = std::fs::remove_dir_all(dir);
}
