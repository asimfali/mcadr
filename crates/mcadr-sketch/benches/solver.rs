//! Constraint solver benchmarks: single coupled chains (medium and large) and multi-component
//! sketches, each on one thread and on all threads.
#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use criterion::{Criterion, criterion_group, criterion_main};
use mcadr_math::Vec2;
use mcadr_sketch::{Constraint, Line, Sketch, solve, solve_incremental};
use rayon::ThreadPool;

fn pools() -> Vec<(String, ThreadPool)> {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    [1, all].into_iter().map(|n| (format!("threads={n}"), rayon::ThreadPoolBuilder::new().num_threads(n).build().expect("thread pool"))).collect()
}

/// A connected polyline chain of `segments` lines with alternating horizontal/vertical/slanted
/// constraints and lengths, slightly perturbed from its solved state.
fn connected_chain(segments: usize) -> Sketch {
    let mut points = BTreeMap::new();
    let mut lines = BTreeMap::new();
    let mut constraints = Vec::new();
    let mut x = 0.0;
    let mut y = 0.0;
    points.insert("p0".to_string(), Vec2::new(0.0, 0.0));
    constraints.push(Constraint::Fix { point: "p0".to_string(), at: None });
    for i in 0..segments {
        let len = 10.0 + (i % 5) as f64 * 2.0;
        if i % 2 == 0 {
            x += len;
        } else {
            y += len;
        }
        let prev = format!("p{i}");
        let cur = format!("p{}", i + 1);
        let lname = format!("l{i}");
        // Perturb initial guess so the solver runs multiple Gauss-Newton iterations.
        let jitter = if i % 3 == 0 { 0.4 } else { -0.3 };
        points.insert(cur.clone(), Vec2::new(x + jitter, y - jitter * 0.7));
        lines.insert(lname.clone(), Line { from: prev, to: cur, construction: false, layer: None });
        if i % 2 == 0 {
            constraints.push(Constraint::Horizontal { line: Some(lname.clone()), points: None });
        } else {
            constraints.push(Constraint::Vertical { line: Some(lname.clone()), points: None });
        }
        constraints.push(Constraint::Length { line: lname, value: len.into() });
    }
    Sketch { points, lines, constraints, ..Sketch::default() }
}

/// `count` independent constrained rectangles in one sketch.
fn wide_rectangles(count: usize) -> Sketch {
    let mut points = BTreeMap::new();
    let mut lines = BTreeMap::new();
    let mut constraints = Vec::new();
    for k in 0..count {
        let ox = (k as f64) * 30.0;
        let (a, b, c, d) = (format!("a{k}"), format!("b{k}"), format!("c{k}"), format!("d{k}"));
        points.insert(a.clone(), Vec2::new(ox, 0.0));
        points.insert(b.clone(), Vec2::new(ox + 20.5, 0.4));
        points.insert(c.clone(), Vec2::new(ox + 19.6, 10.5));
        points.insert(d.clone(), Vec2::new(ox - 0.3, 9.7));
        let (l0, l1, l2, l3) = (format!("l0_{k}"), format!("l1_{k}"), format!("l2_{k}"), format!("l3_{k}"));
        lines.insert(l0.clone(), Line { from: a.clone(), to: b.clone(), construction: false, layer: None });
        lines.insert(l1.clone(), Line { from: b.clone(), to: c.clone(), construction: false, layer: None });
        lines.insert(l2.clone(), Line { from: c.clone(), to: d.clone(), construction: false, layer: None });
        lines.insert(l3.clone(), Line { from: d.clone(), to: a.clone(), construction: false, layer: None });
        constraints.push(Constraint::Fix { point: a, at: None });
        constraints.push(Constraint::Horizontal { line: Some(l0.clone()), points: None });
        constraints.push(Constraint::Vertical { line: Some(l1.clone()), points: None });
        constraints.push(Constraint::Horizontal { line: Some(l2), points: None });
        constraints.push(Constraint::Vertical { line: Some(l3), points: None });
        constraints.push(Constraint::Length { line: l0, value: 20.0.into() });
        constraints.push(Constraint::Length { line: l1, value: 10.0.into() });
    }
    Sketch { points, lines, constraints, ..Sketch::default() }
}

fn bench_chain_25(c: &mut Criterion) {
    let sk = connected_chain(25);
    let mut quick = sk.clone();
    quick.quick = true;
    let mut group = c.benchmark_group("sketch_chain_25");
    for (name, pool) in pools() {
        group.bench_function(format!("full/{name}"), |b| b.iter(|| pool.install(|| solve(&sk).expect("solves"))));
        group.bench_function(format!("quick/{name}"), |b| b.iter(|| pool.install(|| solve(&quick).expect("solves"))));
    }
    group.finish();
}

fn bench_chain_60(c: &mut Criterion) {
    let sk = connected_chain(60);
    let mut quick = sk.clone();
    quick.quick = true;
    let mut group = c.benchmark_group("sketch_chain_60");
    for (name, pool) in pools() {
        group.bench_function(format!("full/{name}"), |b| b.iter(|| pool.install(|| solve(&sk).expect("solves"))));
        group.bench_function(format!("quick/{name}"), |b| b.iter(|| pool.install(|| solve(&quick).expect("solves"))));
    }
    group.finish();
}

fn bench_wide_20(c: &mut Criterion) {
    let sk = wide_rectangles(20);
    let prev = solve(&sk).expect("solves");
    let mut inc_sk = sk.clone();
    inc_sk.quick = true;
    inc_sk.points.insert("c0".to_string(), Vec2::new(21.0, 11.0));
    let touched = BTreeSet::from(["c0".to_string()]);
    let mut group = c.benchmark_group("sketch_wide_20_rects");
    for (name, pool) in pools() {
        group.bench_function(format!("full/{name}"), |b| b.iter(|| pool.install(|| solve(&sk).expect("solves"))));
        group.bench_function(format!("incremental/{name}"), |b| {
            b.iter(|| pool.install(|| solve_incremental(&inc_sk, &touched, &prev).expect("solves")))
        });
    }
    group.finish();
}

criterion_group!(benches, bench_chain_25, bench_chain_60, bench_wide_20);
criterion_main!(benches);
