//! Isolated desktop run. qa/parallel.py supplies a disposable project and a local CLI fixture.
use super::*;
use crate::questions::Action as Ask;

pub(crate) fn key(name: &str, ctrl: bool, shift: bool) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: gpui::Keystroke {
            modifiers: gpui::Modifiers {
                control: ctrl,
                shift,
                ..Default::default()
            },
            key: name.into(),
            key_char: (name.len() == 1 && !ctrl).then(|| name.into()),
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
#[ignore = "run with qa/parallel.py in a disposable directory"]
fn desktop() {
    let Ok(python) = std::env::var("SHELBAY_PROBE") else {
        return;
    };
    let root = std::env::current_dir().unwrap();
    assert!(root.ends_with("ShelbayFixture") && root.join("run").is_file());
    let peer = root.join("Peer");
    std::fs::create_dir(&peer).unwrap();
    std::fs::write(peer.join("package.json"), "{}").unwrap();
    std::fs::write(peer.join("notes.md"), "second").unwrap();
    std::fs::write(root.join("notes.md"), "first").unwrap();
    std::panic::set_hook(Box::new(|p| {
        let _ = std::fs::write("failure.txt", p.to_string());
        std::process::exit(1);
    }));
    gpui_platform::application().run(move |cx: &mut App| {
        cx.open_window(WindowOptions::default(),move |w,cx|{
            cx.new(|cx| {
                let mut v=Native::new(w,cx,Value::Null);
                v.index=v.projects.iter().position(|p|p["id"]==json!(root)).unwrap();
                v.profile=json!({"cli":{"Ollama":python},"roles":{"review":{"cli":["Ollama"]}}});
                for _ in 0..4{
                    let before=v.sidebar;
                    v.key(&key("g",true,true),w,cx);
                    assert_ne!(v.sidebar,before);
                }
                // No physical keyboard input or active user terminal is used.
                v.seq=1;
                v.call("start",json!([1,v.project(),"Probe",["-I","-u","probe.py"],python,true,true])).unwrap();
                v.attach("Probe",Default::default(),true,cx);
                for n in 2..=8 {
                    v.seq=n;
                    v.call("start",json!([n,v.project(),"Probe",["-I","-u","probe.py",n.to_string()],python,true,true])).unwrap();
                    v.attach("Log",Default::default(),false,cx);
                    if n<=4 {v.dock.split(n,if n==4 {2}else{1},n!=2,false);}
                }
                v.resize(cx);
                let win=v.main_window;
                cx.spawn(async move |this,cx|{
                    macro_rules! tick {($ms:expr)=>{cx.background_executor().timer(Duration::from_millis($ms)).await};}
                    macro_rules! ui {($v:ident,$ctx:ident,$body:expr)=>{this.update(cx,|$v,$ctx|$body).unwrap()}}
                    macro_rules! frame_after {($since:expr)=>{{
                        let (tx,rx)=std::sync::mpsc::channel();
                        win.update(cx,|_,w,_|w.on_next_frame(move|_,_|{let _=tx.send(Instant::now());})).unwrap();
                        ui!(v,cx,{cx.notify();let _=v;});
                        loop {
                            if let Ok(time)=rx.try_recv(){break time;}
                            assert!($since.elapsed()<Duration::from_secs(3),"frame timeout");
                            tick!(2);
                        }
                    }}}
                    macro_rules! wait_for {($cond:expr)=>{{
                        let start=Instant::now();
                        while !ui!(v,_cx,($cond)(v)){
                            assert!(start.elapsed()<Duration::from_secs(18),"{} / {}",stringify!($cond),ui!(v,_cx,format!("{} {:?}",v.status,v.sessions.iter().map(|s|(s.id,s.shell.code,s.screen.screen().contents().chars().take(90).collect::<String>())).collect::<Vec<_>>())));
                            tick!(5);
                        }
                    }}}
                    wait_for!(|v:&Native|v.sessions[0].screen.screen().contents().contains("READY"));
                    wait_for!(|_:&Native|(2..=8).all(|n|Path::new(&format!("ready-{n}")).exists()));
                    let terminal_layout=ui!(v,cx,{
                        let saved=v.dock.clone();
                        for id in 2..=8 {v.dock.join(id,1);}
                        v.dock.select(1);
                        v.open_file("test.asset",cx);
                        v.sync_tools(cx);
                        saved
                    });
                    let initial=win.update(cx,|_,w,_|w.viewport_size()).unwrap();
                    let game=tools_dock::JOBS-1;
                    ui!(v,cx,{
                        let groups = v.dock.groups().len();
                        let terminal = v.sessions[v.active].id;
                        v.unity_panels.target = Some(terminal);
                        v.open_unity(game,cx);
                        assert_eq!(v.dock.groups().len(), groups+1);
                        assert!(v.dock.visible(terminal) && v.dock.visible(game));
                        v.select(1,cx);
                        assert!(v.dock.visible(game) && v.dock.visible(v.sessions[1].id));
                        v.select(0,cx);
                        panels::dropped(v,game-3,game,4,cx);
                        assert_eq!(unity_panels::playback_panel(v), Some(game));
                        assert!(v.dock.visible(terminal) && v.dock.visible(game-3) && v.dock.visible(game));
                        assert!(v.tool_focus.is_none());
                        v.unity_panels.target=Some(terminal);
                        cx.notify();
                    });
                    for size in [gpui::size(px(900.),px(680.)),gpui::size(px(1500.),px(900.)),initial] {
                        win.update(cx,|_,w,_|w.resize(size)).unwrap();
                        let since=Instant::now();
                        frame_after!(since);
                        tick!(80);
                        ui!(v,cx,{
                            assert!(v.dock.visible(game) && v.dock.visible(v.sessions[v.active].id));
                            v.unity_panels.check_area();
                            v.unity_panels.target=Some(game);
                            v.select_tool(tools_dock::IDE,cx);
                            cx.notify();
                        });
                        frame_after!(since);
                        ui!(v,cx,{
                            assert!(v.dock.visible(tools_dock::IDE) && v.file=="test.asset" && !v.sessions.is_empty());
                            v.unity_panels.target=Some(v.sessions[v.active].id);
                            v.select_tool(game,cx);
                            cx.notify();
                        });
                    }
                    ui!(v,cx,{v.unity_panels.target=None;cx.notify();});
                    let since=Instant::now();
                    frame_after!(since);
                    let scale=win.update(cx,|_,w,_|w.scale_factor()).unwrap();
                    let [grip,drop_point]=ui!(v,_cx,v.unity_panels.drag_points(scale));
                    let button=gpui::MouseButton::Left;
                    win.update(cx,|_,w,cx|{
                        use gpui::InputEvent;
                        w.dispatch_event(gpui::MouseDownEvent{position:grip,button,first_mouse:false,click_count:1,modifiers:Default::default()}.to_platform_input(),cx);
                        w.dispatch_event(gpui::MouseMoveEvent{position:grip+gpui::point(px(12.),px(0.)),pressed_button:Some(button),modifiers:Default::default()}.to_platform_input(),cx);
                    }).unwrap();
                    frame_after!(since);
                    win.update(cx,|_,w,cx|{
                        use gpui::InputEvent;
                        w.dispatch_event(gpui::MouseMoveEvent{position:drop_point,pressed_button:Some(button),modifiers:Default::default()}.to_platform_input(),cx);
                        assert!(cx.has_active_drag());
                    }).unwrap();
                    frame_after!(since);
                    win.update(cx,|_,w,cx|{
                        use gpui::InputEvent;
                        w.dispatch_event(gpui::MouseUpEvent{position:drop_point,button,click_count:1,modifiers:Default::default()}.to_platform_input(),cx);
                    }).unwrap();
                    frame_after!(since);
                    ui!(v,cx,{
                        assert!(v.dock.visible(game) && !v.dock.visible(game-3));
                        assert!(!v.detached.contains_key(&game) && !v.unity_panels.moving);
                        v.close_tool(game,cx);
                        assert_eq!(unity_panels::playback_panel(v), Some(game-3));
                        assert!(v.dock.visible(v.sessions[v.active].id));
                        panels::dropped(v,game, v.sessions[v.active].id,0,cx);
                        assert!(v.dock.visible(game) && v.dock.visible(game-3));
                        assert_eq!(unity_panels::playback_panel(v), Some(game));
                        v.focus_terminal(cx);
                        assert_eq!(unity_panels::playback_panel(v), Some(game-3));
                        v.close_tool(game,cx);
                        v.close_tool(game-3,cx);
                        assert_eq!(unity_panels::playback_panel(v), None);
                        assert!(!v.dock.visible(game));
                        v.close_code_tab("test.asset",cx);
                        v.dock=terminal_layout;
                        v.resize(cx);
                    });
                    win.update(cx,|_,w,cx|this.update(cx,|v,cx|{
                        use codeview::Side;
                        v.reader_probe(w,cx);
                        v.open_file("TODO.md",cx);
                        v.sync_tools(cx);
                        v.code="one\ntwo".into();
                        v.caret=0;
                        for (name,side) in [("left",Side::Left),("right",Side::Right),("down",Side::Bottom),("up",Side::Top)] {
                            let mut event=key(name,false,false);
                            event.keystroke.modifiers.alt=true;
                            v.key(&event,w,cx);
                            assert_eq!(v.codeview.side,side);
                            assert_eq!(v.code,"one\ntwo");
                            assert!(v.dock.visible(tools_dock::IDE) && v.editor_focus);
                        }
                        for (name,text) in [("down","two\none"),("up","one\ntwo")] {
                            let mut event=key(name,false,true);
                            event.keystroke.modifiers.alt=true;
                            v.key(&event,w,cx);
                            assert_eq!(v.code,text);
                            assert_eq!(v.codeview.side,Side::Top);
                        }
                        v.code=v.original.clone();
                        v.close_code_tab("TODO.md",cx);
                        v.sync_tools(cx);
                    })).unwrap().unwrap();
                    // Let ConPTY finish redrawing after the editor layout changes.
                    tick!(200);
                    ui!(v,_cx,(v.sender)(json!([1,"\r\nColor?\r\n› 1. Blue\r\n2. Green\r\n"])));
                    wait_for!(|v:&Native|v.sessions[0].ask.option_count()==2);
                    ui!(v,cx,{
                        assert!(!v.sessions[1].ask.visible());
                        v.question_action(1,v.sessions[0].ask.revision,Ask::Choose(2),cx);
                        v.shell_key(0,&key("x",false,false),cx);
                        v.shell_key(0,&key("enter",false,false),cx);
                        (v.sender)(json!([1,"Do you want to proceed? [y/n]\r\n1. Yes\r\n2. No\r\n"]));
                    });
                    wait_for!(|v:&Native|v.sessions[0].alert);
                    ui!(v,cx,{
                        v.shell_key(0,&key("x",false,false),cx);
                        v.question_action(1,v.sessions[0].ask.revision,Ask::Accept,cx);
                        assert!(v.sessions[0].ask.visible() && v.sessions[0].alert);
                        v.question_action(1,v.sessions[0].ask.revision,Ask::Close,cx);
                        assert!(!v.sessions[0].ask.visible() && v.sessions[0].alert);
                        v.sessions[0].alert=false;
                        v.sessions[0].question.clear();
                    });
                    tick!(100);
                    assert!(!ui!(v,_cx,v.sessions[0].screen.screen().contents().contains("ACK")));
                    assert_eq!(ui!(v,_cx,v.dock.groups().len()),4);
                    ui!(v,_cx,(v.sender)(json!([1,"\r\nSHELBAY_ASK {\"question\":\"Mode?\",\"options\":[\"One\",\"Two\"]}\r\n"])));
                    wait_for!(|v:&Native|v.sessions[0].ask.option_count()==2);
                    for name in ["left","right"] {
                        win.update(cx,|_,w,cx|this.update(cx,|v,cx|v.key(&key(name,false,true),w,cx))).unwrap().unwrap();
                    }
                    wait_for!(|v:&Native|v.sessions[0].screen.screen().contents().contains("LR"));
                    ui!(v,cx,v.detach(1,gpui::point(px(30.),px(30.)),cx));
                    tick!(180);
                    ui!(v,cx,{
                        assert!(v.detached.contains_key(&1));
                        for name in ["left","right"]{v.shell_key(0,&key(name,false,true),cx);}
                        assert!(!v.finder);
                    });
                    wait_for!(|v:&Native|v.sessions[0].screen.screen().contents().contains("LRLR"));
                    ui!(v,cx,{
                        assert!(v.sessions[0].ask.visible() && !v.finder);
                        v.question_action(1,v.sessions[0].ask.revision,Ask::Close,cx);
                        v.select(0,cx);
                        (v.sender)(json!([2,"SELECTED\r\n".repeat(80)]));
                    });
                    wait_for!(|v:&Native|v.sessions[1].history()>5 && v.sessions[1].screen.screen().contents().starts_with("SELECTED"));
                    ui!(v,_cx,{
                        let s=&mut v.sessions[1];
                        let row=s.history();
                        s.drag_text((row,0),(row,8));
                        s.scroll_rows(3.);
                        assert_eq!(s.selection.as_ref().unwrap().copy(),"SELECTED");
                    });
                    let mut samples=Vec::new();
                    for load in [false,true] {
                        for jobs in [1,2,4] {
                            for round in 0..5 {
                                std::fs::write("round.txt",format!("load={load} jobs={jobs} round={round}")).unwrap();
                                let start=Instant::now();
                                let prior=ui!(v,cx,{
                                    let n=v.sessions.len();
                                    for _ in 0..jobs {v.queue_probe("probe-ok",false,cx);}
                                    if load {
                                        for i in 2..=8 {
                                            let tx=v.sender.clone();
                                            std::thread::spawn(move||{
                                                for _ in 0..35{
                                                    tx(json!([i,"flow 0123456789\r\n".repeat(120)]));
                                                    std::thread::sleep(Duration::from_millis(4));
                                                }
                                            });
                                        }
                                    }
                                    v.sessions[7].alert=false;
                                    v.sessions[7].question.clear();
                                    (v.sender)(json!([8,"Do you want to proceed? [y/n]\r\n"]));
                                    v.area.0+=11.;
                                    v.resize(cx);
                                    n
                                });
                                let mut latency=vec![];
                                let mut alert=None;
                                let mut decision=None;
                                for i in 0..4 {
                                    let expected=format!("ACK{}!",samples.len()*4+i+1);
                                    let at=Instant::now();
                                    win.update(cx,|_,w,cx|this.update(cx,|v,cx|{
                                        assert!(v.active==0 && v.tool_focus.is_none() && v.dock.visible(1));
                                        v.key(&key("x",false,false),w,cx);
                                    })).unwrap().unwrap();
                                    wait_for!(|v:&Native|{
                                        if v.jobs.queue.starting.is_some() || v.sessions.len()>prior {
                                            decision.get_or_insert(start.elapsed().as_micros());
                                        }
                                        v.sessions[0].screen.screen().contents().contains(&expected)
                                    });
                                    let painted=frame_after!(at);
                                    latency.push(painted.duration_since(at).as_micros());
                                    if ui!(v,_cx,v.sessions[7].alert){alert.get_or_insert(painted.duration_since(start).as_micros());}
                                    if ui!(v,_cx,v.jobs.queue.starting.is_some()||v.sessions.len()>prior){decision.get_or_insert(start.elapsed().as_micros());}
                                }
                                // A short ACK may now arrive before the prompt behind a flood.
                                if alert.is_none() {
                                    wait_for!(|v:&Native|v.sessions[7].alert);
                                    alert=Some(frame_after!(start).duration_since(start).as_micros());
                                }
                                wait_for!(|v:&Native|v.jobs.queue.starting.is_some()||v.sessions.len()>prior);
                                decision.get_or_insert(start.elapsed().as_micros());
                                let mut switches = vec![];
                                for index in [7,0] {
                                    let at = Instant::now();
                                    ui!(v,cx,v.select(index,cx));
                                    let (tx,rx)=std::sync::mpsc::channel();
                                    win.update(cx,|_,w,_|w.on_next_frame(move|_,_|{let _=tx.send(Instant::now());})).unwrap();
                                    let time = loop {
                                        if let Ok(t)=rx.try_recv(){break t;}
                                        assert!(at.elapsed()<Duration::from_secs(3),"tab timeout");
                                        tick!(2);
                                    };
                                    assert!(ui!(v,_cx,v.active==index && v.dock.visible(v.sessions[index].id)));
                                    switches.push(time.duration_since(at).as_micros());
                                }
                                wait_for!(|v:&Native|v.sessions.len()==prior+jobs&&v.sessions[prior..].iter().all(|s|s.ended));
                                ui!(v,cx,{
                                    assert!(v.sessions[prior..].iter().all(|s|s.shell.code==Some(0)));
                                    assert!(v.sessions[..8].iter().all(|s|!s.ended));
                                    assert_eq!(v.active,0);
                                    assert_eq!(v.sessions[1].selection.as_ref().unwrap().copy(),"SELECTED");
                                    assert_eq!(v.sessions[1].shown_mut().scrollback(),3);
                                    while v.sessions.len()>prior {v.close_term(v.sessions.len()-1,cx);}
                                });
                                samples.push(json!({"jobs":jobs,"load":load,"round":round,"frame_us":latency,"switch_us":switches,"alert_us":alert.unwrap(),"decision_us":decision,"elapsed_ms":start.elapsed().as_millis()}));
                            }
                        }
                    }
                    let saved_profile=ui!(v,cx,{
                        let profile=v.profile.clone();
                        let index=v.projects.iter().position(|p|p["id"]==json!(peer)).unwrap();
                        assert!(v.choose(index,cx));
                        v.seq+=1;
                        v.call("start",json!([v.seq,v.project(),"Probe",["-I","-u",root.join("probe.py")],python,true,true])).unwrap();
                        v.attach("Peer",Default::default(),true,cx);
                        profile
                    });
                    wait_for!(|v:&Native|v.sessions[8].screen.screen().contents().contains("READY"));
                    ui!(v,cx,{
                        v.select(0,cx);
                        v.open_file("notes.md",cx);
                        v.sync_tools(cx);
                        v.open_unity(game,cx);
                        assert_eq!(v.code,"first");
                        v.code.push_str(" edited");
                        v.select(8,cx);
                        assert_eq!(Path::new(&v.project()),peer);
                        assert_eq!(Path::new(v.unity_project()), root);
                        assert!(v.unity_panels.open.contains(&game) && v.dock.visible(game));
                        v.close_tool(game,cx);
                        assert!(v.foreign_document() && v.dock.visible(tools_dock::IDE));
                        v.open_file("notes.md",cx);
                        assert_eq!(v.code,"first edited");
                        assert_eq!(v.edit.owner.as_deref().map(Path::new),Some(root.as_path()));
                        v.run_editor("save",cx);
                        assert_eq!(std::fs::read_to_string(root.join("notes.md")).unwrap(),"first edited");
                        assert_eq!(std::fs::read_to_string(peer.join("notes.md")).unwrap(),"second");
                        v.open_file("notes.md",cx);
                        assert_eq!(v.code,"second");
                        assert_eq!(v.edit.owner.as_deref().map(Path::new),Some(peer.as_path()));
                        v.select(0,cx);
                        let closing=v.sessions[8].id;
                        v.sidebar_close(closing,false,cx);
                        assert_eq!(v.closing,Some(closing));
                        assert_eq!(v.sessions.len(),9);
                        assert!(v.sessions.iter().all(|s|!s.ended));
                        v.call("input",json!([closing,"x"])).unwrap();
                    });
                    wait_for!(|v:&Native|v.sessions[8].screen.screen().contents().contains("ACK1!"));
                    ui!(v,cx,{
                        let closing=v.sessions[8].id;
                        v.sidebar_close(closing,true,cx);
                        assert_eq!(v.closing,None);
                        assert_eq!(v.sessions.len(),8);
                        assert_eq!(v.active,0);
                        assert!(v.sessions.iter().enumerate().all(|(i,s)|s.id==i as u64+1 && !s.ended));
                        assert_eq!(v.code,"second");
                        v.close_code_tab("notes.md",cx);
                        v.sync_tools(cx);
                        v.profile=saved_profile;
                        v.shell_key(0,&key("x",false,false),cx);
                    });
                    wait_for!(|v:&Native|v.sessions[0].screen.screen().contents().contains("ACK121!"));
                    ui!(v,cx,{
                        v.seq+=1;
                        let id=v.seq;
                        let script=r#"from pathlib import Path
p=input().strip().strip('"')
assert Path(p).is_absolute() and Path(p).read_text()=='# test'
print('FILE-OK')"#;
                        std::fs::write(root.join("read_attachment.py"),script).unwrap();
                        v.call("start",json!([id,v.project(),"Probe",["-I","-u","read_attachment.py"],python,true,true])).unwrap();
                        v.attach("Codex",Default::default(),false,cx);
                        assert_eq!(jobs::agent_rows(v),vec![(id,0)]);
                        v.drop_files(Some(id),&gpui::ExternalPaths(vec![root.join("test file.md")].into()),cx);
                        assert_eq!(v.active,0);
                    });
                    tick!(200);
                    ui!(v,_cx,{
                        assert!(!v.sessions[8].ended);
                        v.call("input",json!([v.sessions[8].id,"\r"])).unwrap();
                    });
                    wait_for!(|v:&Native|v.sessions[8].ended);
                    ui!(v,cx,{
                        assert!(v.sessions[8].screen.screen().contents().contains("FILE-OK"),"{}",v.sessions[8].screen.screen().contents());
                        v.close_term(8,cx);
                    });
                    jobs::probe_dispatch(&this,cx).await;
                    changes::probe_gate(&this,cx).await;
                    ui!(v,cx,{
                        v.queue_probe("repair",false,cx);
                        v.queue_probe("compile",true,cx);
                        v.queue_probe("test-build",true,cx);
                    });
                    wait_for!(|v:&Native|v.sessions.len()==11 && v.sessions[10].ended);
                    ui!(v,cx,{
                        assert!(v.sessions[8..].iter().all(|s|s.shell.code==Some(0)));
                        assert!(root.join("passed.txt").is_file());
                        assert_eq!(v.sessions[10].job.after,Some(v.sessions[9].id));
                        assert_eq!(jobs::agent_rows(v), v.sessions[8..].iter().map(|s|(s.id,0)).collect::<Vec<_>>());
                        v.agent_view=true;
                        v.select(10,cx);
                    });
                    tick!(100);
                    ui!(v,cx,{
                        assert_eq!(v.active,10);
                        v.agent_view=false;
                        while v.sessions.len()>8 {v.close_term(v.sessions.len()-1,cx);}
                    });
                    ui!(v,cx,{
                        v.queue_probe("edit-fixture",false,cx);
                        v.queue_probe("compile-fail",true,cx);
                        v.queue_probe("must-not-run",true,cx);
                    });
                    wait_for!(|v:&Native|v.sessions.len()==10 && v.sessions[9].ended);
                    ui!(v,_cx,(v.sender)(json!([v.sessions[8].id,"SHELBAY_ASK {\"question\":\"Mode?\",\"options\":[\"A\",\"B\"]}\r\n"])));
                    wait_for!(|v:&Native|v.sessions[8].ask.option_count()==2);
                    tick!(550);
                    ui!(v,cx,{
                        assert_eq!(v.jobs.queue.len(),1);
                        assert_eq!(v.sessions.len(),10);
                        assert_eq!(v.sessions[9].shell.code,Some(1));
                        assert!(root.join("sum.pyc").is_file() && !root.join("unexpected.txt").exists());
                        let id=v.sessions[8].id;
                        let files=v.sessions[8].job.outputs.clone();
                        assert_eq!(files.len(),4);
                        let screen=v.sessions[8].screen.screen();
                        let point=screen.rows(0,screen.size().1).enumerate()
                            .find_map(|(row,line)|line.find("./TODO.md").map(|start|(row,start+3))).unwrap();
                        assert!(v.follow_link(id,point,0,cx));
                        assert_eq!(v.file,"TODO.md");
                        assert_eq!(v.code,"# Tasks");
                        v.view_output(id,files[0].clone(),cx);
                        assert_eq!(v.code,"# test");
                        v.code.push_str(" changed");
                        v.view_output(id,files[1].clone(),cx);
                        assert_eq!(v.code,"# test changed");
                        v.run_editor("save",cx);
                        assert_eq!(v.code,v.original);
                        v.view_output(id,files[1].clone(),cx);
                        assert_eq!(v.code,"{}");
                        v.view_output(id,files[2].clone(),cx);
                        assert!(v.code.starts_with("%YAML"));
                        v.view_output(id,files[3].clone(),cx);
                        assert_eq!(v.browser.selected(),Some(Path::new("test.png")));
                        let before=v.jobs.drafts.len();
                        let rev=v.sessions[8].ask.revision;
                        v.question_action(id,rev,Ask::Choose(2),cx);
                        v.shell_key(8,&key("z",false,false),cx);
                        v.question_action(id,rev,Ask::Accept,cx);
                        assert_eq!(v.jobs.drafts.len(),before);
                        v.question_action(id,v.sessions[8].ask.revision,Ask::Accept,cx);
                        assert_eq!(v.jobs.drafts.len(),before+1);
                        assert!(v.jobs.drafts.last().unwrap().fields[0].ends_with(": z"));
                        assert!(!v.sessions[8].ask.visible());
                        assert_eq!(v.jobs.queue.len(),1);
                        let (tree,base)=guard::worktree(&root,id).unwrap();
                        let copy=tree.join(&files[0]);
                        std::fs::write(&copy,"worktree").unwrap();
                        v.sessions[8].job.tree=tree.to_str().unwrap().into();
                        v.changes.entries.push(changes::Entry{
                            project:v.project(),id,label:"QA".into(),tree:v.sessions[8].job.tree.clone(),
                            base:base.clone(),scope:vec![files[0].clone()],applied:None,
                        });
                        v.view_output(id,files[0].clone(),cx);
                        assert_eq!(v.code,"worktree");
                        v.code.push_str(" only");
                        v.run_editor("save",cx);
                        assert_eq!(std::fs::read_to_string(&copy).unwrap(),"worktree only");
                        assert_eq!(std::fs::read_to_string(root.join(&files[0])).unwrap(),"# test changed");
                        std::fs::remove_file(copy).unwrap();
                        guard::cleanup(&root,&tree,&base).unwrap();
                        let image=gpui::ClipboardItem{entries:vec![gpui::ClipboardEntry::Image(gpui::Image{
                            id:123,format:gpui::ImageFormat::Png,bytes:std::fs::read("test.png").unwrap()
                        })]};
                        assert!(v.insert_files(Some(id),&image,cx));
                        let d=v.jobs.drafts.last().unwrap();
                        assert_eq!(d.parent,id);
                        let temp=std::path::PathBuf::from(d.fields[0].trim().trim_matches('"'));
                        assert!(temp.starts_with(root.join("ShelbayTemp/Attachments")));
                        assert_eq!(std::fs::read(&temp).unwrap(),std::fs::read("test.png").unwrap());
                        v.drop_files(None,&gpui::ExternalPaths(vec![root.join("test file.md")].into()),cx);
                        assert!(v.jobs.drafts.last().unwrap().fields[0].contains("test file.md"));
                        v.jobs.drafts.pop();
                        assert!(!temp.exists());
                        assert!(v.insert_files(Some(id),&image,cx));
                        let temp=std::path::PathBuf::from(v.jobs.drafts.last().unwrap().fields[0].trim().trim_matches('"'));
                        assert!(temp.exists());
                        v.shutdown_sessions();
                        assert!(!temp.exists());
                        std::fs::write("measure.json",json!(samples).to_string()).unwrap();
                        cx.quit();
                    });
                }).detach();
                v
            })
        }).detach_and_log_err(cx);
    });
}
