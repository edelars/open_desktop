use std::{hint::black_box,time::Instant};
#[derive(Clone,Copy)]
struct Entry { tag:u64, addend:u64, leaf:u64, frame:u64 }
fn run(n:usize) -> f64 {
 let mut v=vec![Entry{tag:0,addend:0,leaf:0,frame:0};n];
 let empty=Entry{tag:u64::MAX,addend:0,leaf:u64::MAX,frame:u64::MAX};
 let t=Instant::now();
 for _ in 0..10000 { black_box(&mut v).fill(black_box(empty)); }
 let ns=t.elapsed().as_nanos() as f64 / 10000.;
 let e=black_box(v[0]); black_box((e.tag,e.addend,e.leaf,e.frame)); ns
}
fn main(){ assert_eq!(std::mem::size_of::<Entry>(),32); for i in 0..9 {let (a,b)=if i%2==0 {(run(1024),run(4096))} else {let b=run(4096);let a=run(1024);(a,b)}; println!("{} {:.1} {:.1}",i,a,b);}}
