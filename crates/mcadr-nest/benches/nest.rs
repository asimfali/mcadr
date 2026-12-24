#![allow(clippy::expect_used)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mcadr_math::Vec2;
use mcadr_nest::{NestProfile, PartBlank, SheetProfile, nest, nest_report};
use mcadr_ops::FlatPiece;

fn rect_outer(w: f64, h: f64) -> Vec<FlatPiece> {
    let p0 = Vec2::new(0.0, 0.0);
    let p1 = Vec2::new(w, 0.0);
    let p2 = Vec2::new(w, h);
    let p3 = Vec2::new(0.0, h);
    vec![FlatPiece::Line(p0, p1), FlatPiece::Line(p1, p2), FlatPiece::Line(p2, p3), FlatPiece::Line(p3, p0)]
}

fn trapezoid_outer(bottom: f64, top: f64, h: f64) -> Vec<FlatPiece> {
    let p0 = Vec2::new(0.0, 0.0);
    let p1 = Vec2::new(bottom, 0.0);
    let p2 = Vec2::new(top, h);
    let p3 = Vec2::new(0.0, h);
    vec![FlatPiece::Line(p0, p1), FlatPiece::Line(p1, p2), FlatPiece::Line(p2, p3), FlatPiece::Line(p3, p0)]
}

fn fixture() -> (Vec<PartBlank>, Vec<u32>, NestProfile) {
    let frame_inner = vec![
        FlatPiece::Line(Vec2::new(30.0, 30.0), Vec2::new(220.0, 30.0)),
        FlatPiece::Line(Vec2::new(220.0, 30.0), Vec2::new(220.0, 170.0)),
        FlatPiece::Line(Vec2::new(220.0, 170.0), Vec2::new(30.0, 170.0)),
        FlatPiece::Line(Vec2::new(30.0, 170.0), Vec2::new(30.0, 30.0)),
    ];
    let parts = vec![
        PartBlank {
            id: "frame".into(),
            material: "Steel".into(),
            thickness: 2.0,
            outer: rect_outer(250.0, 200.0),
            inner: frame_inner,
            bends: Vec::new(),
        },
        PartBlank {
            id: "gusset".into(),
            material: "Steel".into(),
            thickness: 2.0,
            outer: trapezoid_outer(140.0, 80.0, 100.0),
            inner: Vec::new(),
            bends: Vec::new(),
        },
        PartBlank {
            id: "small".into(),
            material: "Steel".into(),
            thickness: 2.0,
            outer: rect_outer(70.0, 50.0),
            inner: Vec::new(),
            bends: Vec::new(),
        },
    ];
    let counts = vec![8, 24, 32];
    let profile = NestProfile {
        sheet: SheetProfile { width: 1250.0, height: 2500.0, margin: 10.0 },
        gap: 5.0,
        kerf: 0.2,
        bridges: Default::default(),
        rotation: Default::default(),
        cassette: Default::default(),
        fill: Default::default(),
        weights: Default::default(),
        dxf: Default::default(),
    };
    (parts, counts, profile)
}

fn bench_nest(c: &mut Criterion) {
    let (parts, counts, profile) = fixture();
    let mut group = c.benchmark_group("nest_64_mixed_parts");
    group.sample_size(10);

    let single = rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("single-thread pool");
    group.bench_function("1_thread", |b| {
        b.iter(|| {
            single.install(|| {
                let res = nest(black_box(&parts), black_box(&counts), black_box(&profile)).expect("nest");
                let rep = nest_report(&res, &parts, &profile).expect("report");
                black_box((res, rep))
            })
        })
    });

    group.bench_function("all_threads", |b| {
        b.iter(|| {
            let res = nest(black_box(&parts), black_box(&counts), black_box(&profile)).expect("nest");
            let rep = nest_report(&res, &parts, &profile).expect("report");
            black_box((res, rep))
        })
    });
    group.finish();
}

criterion_group!(benches, bench_nest);
criterion_main!(benches);
