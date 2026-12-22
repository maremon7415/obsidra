use adw::prelude::*; use gtk::glib; use std::time::Instant;
fn rss()->String{std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l|l.starts_with("VmRSS")).unwrap().into()}
fn main(){ let app=adw::Application::builder().application_id("a.b.c").flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
 app.connect_activate(|app|{ let app=app.clone();
  let view=gtk::TextView::builder().monospace(true).build(); let sw=gtk::ScrolledWindow::builder().child(&view).build();
  let w=adw::ApplicationWindow::builder().application(&app).default_width(1000).default_height(700).content(&sw).build(); w.present();
  glib::spawn_future_local(async move{
   glib::timeout_future(std::time::Duration::from_millis(500)).await;
   let line="    let value = some_function(argument, 12345); // a comment here\n";
   let mut cases:Vec<(String,String,bool)>=vec![];
   for mb in [0usize;0]{cases.push((format!("{mb}MB lines"),line.repeat(mb*(1<<20)/line.len()),false));}
   for kb in [2usize,10,50,200,1000]{for wrap in [false,true]{cases.push((format!("one line {kb}KB wrap {wrap}"),"{\"a\":12, \"bcd\":\"efgh\"},".repeat(kb*1024/22),wrap));}}
   for (name,text,wrap) in cases {
    view.set_wrap_mode(if wrap{gtk::WrapMode::WordChar}else{gtk::WrapMode::None});
    let b=view.buffer(); b.set_text(""); glib::timeout_future(std::time::Duration::from_millis(300)).await;
    let r0=rss(); let t=Instant::now(); b.set_text(&text); let set=t.elapsed(); b.place_cursor(&b.start_iter());
    let c=view.frame_clock().unwrap();
    let (tx,rx)=async_channel::unbounded(); let id=c.connect_after_paint(move |_|{let _=tx.try_send(());}); view.queue_draw(); rx.recv().await.ok(); let first=t.elapsed();
    // idle
    let (ti,ri)=async_channel::bounded(1); glib::idle_add_local_full(glib::Priority::LOW,move||{let _=ti.try_send(());glib::ControlFlow::Break}); ri.recv().await.ok(); let idle=t.elapsed();
    let mut worst=0; let mut paint=0; let mut it=b.iter_at_offset(b.char_count()/2);
    for _ in 0..10{ let t=Instant::now(); b.insert(&mut it,"x"); worst=worst.max(t.elapsed().as_micros()); while rx.try_recv().is_ok(){} view.queue_draw(); let t=Instant::now(); rx.recv().await.ok(); paint=paint.max(t.elapsed().as_micros());}
    let t=Instant::now(); let s=b.text(&b.start_iter(),&b.end_iter(),true); let get=t.elapsed(); drop(s);
    println!("{name}: set {set:?} first {first:?} idle {idle:?} key {worst}us paint {paint}us get {get:?} {r0} -> {}",rss()); c.disconnect(id);
   } app.quit(); }); }); app.run_with_args::<&str>(&[]); }
