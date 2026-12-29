//! Stand-alone recorder for testing: `recorder [config.json]`, then JSON commands on stdin.
//! `recorder --mics` lists microphones.
fn main() {
    let arg = std::env::args().nth(1);
    if arg.as_deref() == Some("--mics") {
        let _com = recorder::Com::init();
        println!("{}", serde_json::to_string(&recorder::audio::mics().unwrap_or_default()).unwrap_or_default());
        return;
    }
    if arg.as_deref() == Some("--share") {
        // `recorder --share clip.json [MB]`: make a small copy and report it.
        let clip: recorder::save::Clip = serde_json::from_slice(&std::fs::read(std::env::args().nth(2).expect("clip json")).expect("read")).expect("json");
        let dir = clip.file.parent().expect("folder").to_path_buf();
        let t = std::time::Instant::now();
        let r = recorder::share::make(&dir, &clip, std::env::args().nth(3).and_then(|m| m.parse::<u64>().ok()).unwrap_or(19) * 1_000_000, &false.into(), &|_| {});
        println!("{r:?} in {:.1}s", t.elapsed().as_secs_f32());
        return;
    }
    if arg.as_deref() == Some("--edit") {
        // `recorder --edit edit.json clips-folder`
        let read = |p: &std::path::Path| std::fs::read(p).expect("read");
        let edit: recorder::edit::Edit = serde_json::from_slice(&read(std::env::args().nth(2).expect("edit json").as_ref())).expect("json");
        let dir = std::path::PathBuf::from(std::env::args().nth(3).expect("folder"));
        let clips: Vec<recorder::save::Clip> = std::fs::read_dir(recorder::save::meta_dir(&dir)).expect("clips").flatten().filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()).collect();
        let t = std::time::Instant::now();
        match recorder::edit::export(&dir, &edit, &clips, &false.into(), &|_| {}) {
            Ok(c) => println!("{}", serde_json::to_string(&c).expect("json")),
            Err(e) => println!("ERROR {e:#}"),
        }
        eprintln!("{:.1}s", t.elapsed().as_secs_f32());
        return;
    }
    if arg.as_deref() == Some("--combine") {
        // `recorder --combine clips-folder`: join overlapping clips. The originals stay.
        let dir = std::path::PathBuf::from(std::env::args().nth(2).expect("folder"));
        let mut clips: Vec<recorder::save::Clip> = std::fs::read_dir(recorder::save::meta_dir(&dir)).expect("clips").flatten().filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()).collect();
        clips.iter_mut().for_each(|c| c.file = dir.join(c.file.file_name().expect("name")));
        clips.retain(|c| c.file.exists());
        let t = std::time::Instant::now();
        println!("{:#?} in {:.1}s", recorder::combine::run(&dir, &clips, &false.into(), &|_| {}), t.elapsed().as_secs_f32());
        return;
    }
    let cfg = arg.and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    recorder::run_process(cfg, false);
}
