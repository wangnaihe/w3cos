use std::time::Instant;
use w3cos_core::Value;
use w3cos_runtime::{dom,incremental_layout,jsdom};

fn div(p: u32,t: &str, id: &str, styles: &[(&str,&str)]) -> u32 {
    let n=dom::create_element(t);
    dom::set_attribute(n,"id",id);
    for &(k,v) in styles { dom::set_style_property(n,k,v); }
    dom::append_child(p,n);
    n
}
fn fillers(p: u32) {
    for i in 0..1200 {
        div(p,"div",&format!("idle{i}"),&[("width","100px"),("height","4px")]);
    }
}
fn node(id: &str) -> Value {
    jsdom::document_value().call_method("getElementById",vec![Value::string(id)])
}
fn setup(w: &str,b: &str,c: &str, late: bool) -> [u32;3] {
    dom::reset_document();
    jsdom::reset_bridge();
    incremental_layout::invalidate();
    jsdom::set_viewport(1100.0,760.0);
    let body=dom::body_id();
    dom::set_style_property(body,"margin","0px");
    let sc=div(body,"div","sc",&[("width","720px"),("height","320px"),("overflow","hidden")]);
    if late { fillers(sc); }
    let a=div(sc,"div","a",&[("width",w),("display","flex"),("flex-direction","row"),("flex-wrap","wrap")]);
    for i in 0..80 {
        div(a,"div",&format!("p{i}"),&[
            ("width","160px"),("height","32px"),("flex-basis","160px"),
            ("flex-shrink","0"),("flex-grow","0"),("margin","0px"),("padding","0px"),
        ]);
    }
    let b=div(sc,"div","b",&[("width","500px"),("height",b)]);
    let c=div(sc,"div","c",&[("width","500px"),("height",c)]);
    div(sc,"div","tail",&[("width","500px"),("height","100px")]);
    if !late { fillers(sc); }
    div(body,"div","vprobe",&[("width","50%"),("height","1px")]);
    div(body,"div","guard",&[("width","16px"),("height","24px"),("margin-left","1px")]);
    assert!(incremental_layout::flush());
    assert_eq!(incremental_layout::last_flush_stats().kind,"rebuild");
    [a,b,c]
}
fn rect(id: &str,k: &str) -> u64 {
    node(id).call_method("getBoundingClientRect",vec![]).get_property(k).to_number().to_bits()
}
fn observe() -> [u64;8] {
    [rect("a","width"),rect("b","height"),rect("c","height"),rect("tail","y"),
     node("sc").get_property("scrollHeight").to_number().to_bits(),
     rect("a","height"),rect("p39","y"),rect("p79","y")]
}
fn fresh(w: &'static str,b: &'static str,c: &'static str, late: bool) -> [u64;8] {
    std::thread::spawn(move||{ setup(w,b,c,late); observe() }).join().expect("fresh oracle")
}
fn cpu_ns() -> u64 {
    let mut t=libc::timespec {tv_sec:0,tv_nsec:0};
    assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID,&mut t) },0);
    t.tv_sec as u64*1_000_000_000+t.tv_nsec as u64
}
fn timed(edit: impl FnOnce()) -> ([u64;2], &'static str) {
    let w=Instant::now();
    let c=cpu_ns();
    edit();
    let ok=incremental_layout::flush();
    let cpu=cpu_ns()-c;
    let wall=w.elapsed().as_nanos() as u64;
    assert!(ok);
    ([wall,cpu],incremental_layout::last_flush_stats().kind)
}
fn stats(samples: &[[u64;2]]) -> [u64;4] {
    let pick=|col,percent| {
        let mut values=samples.iter().map(|v|v[col]).collect::<Vec<_>>();
        values.sort_unstable();
        values[(values.len()-1)*percent/100]
    };
    [pick(0,50),pick(0,95),pick(1,50),pick(1,95)]
}
fn half_viewport(expected: f64) {
    assert_eq!(f64::from_bits(rect("vprobe","width")),expected);
}
fn viewport() {
    let [a,b,c]=setup("500px","100px","100px",false);
    let _=observe();
    half_viewport(550.0);
    for width in ["360px","640px"] {
        let (_,route)=timed(||dom::set_style_property(a,"width",width));
        assert_eq!(route,"retained");
        let _=observe();
    }
    jsdom::set_viewport(1300.0,760.0);
    assert!(incremental_layout::flush());
    half_viewport(650.0);
    jsdom::set_viewport(1100.0,760.0);
    let (_,replay)=timed(||dom::set_style_property(a,"width","360px"));
    let observed=observe();
    let w=f64::from_bits(observed[0]);
    println!("[viewport-memo] q_width=650 restored={replay} observed_a={w}");
    assert_eq!(replay,"memo");
    assert_eq!(w,360.0);
    half_viewport(550.0);
    let (_,post)=timed(||{
        dom::set_style_property(b,"height","140px");
        dom::set_style_property(c,"height","130px");
    });
    let after=observe();
    assert_eq!(post,"retained");
    assert_eq!(after,fresh("360px","140px","130px",false));
    println!("[viewport-after] route={post} fresh=true");
}
fn main() {
    let args=std::env::args().nth(1).expect("early/late/viewport");
    if args=="viewport" {viewport();return;}
    let late=args=="late";
    assert!(late||args=="early");
    let direct=std::env::var("DOT_WIDTH_MEMO_TARGET").as_deref()==Ok("1");
    let wide=fresh("640px","100px","100px",late);
    let narrow=fresh("360px","100px","100px",late);
    assert_eq!([f64::from_bits(wide[5]),f64::from_bits(narrow[5])],[640.0,1280.0]);
    assert_eq!(f64::from_bits(narrow[7])-f64::from_bits(wide[7]),640.0);
    // Both widths enter the cache through a positively observed retained
    // solve, even for the late host that is absent from the initial seeds.
    let [a,_,_]=setup("500px","100px","100px",late);
    let _=observe();
    for (w,expected) in [("360px",narrow),("640px",wide)] {
        let (_,route)=timed(||dom::set_style_property(a,"width",w));
        assert_eq!(route,"retained");
        assert_eq!(observe(),expected);
    }
    let mut samples=Vec::new();
    for i in 0..120 {
        let (w,expected)=if i%2==0 {("360px",narrow)} else {("640px",wide)};
        let (ns,route)=timed(||dom::set_style_property(a,"width",w));
        assert_eq!(route,"memo");
        assert_eq!(observe(),expected);
        if i>=24 {samples.push(ns);}
    }
    println!("{}",serde_json::json!({"position":args,"direct":direct,"n":samples.len(),"warm_retained":2,
      "width_memo":true,"ns_wall50_wall95_cpu50_cpu95":stats(&samples)}));
}
