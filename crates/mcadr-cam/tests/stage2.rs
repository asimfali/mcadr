//! Stage 2 tests: incremental safe common cutting, cluster size limit, smart lead-in shortening,
//! auto tip-up micro-joints, safe rapid frog-leap detection and Dry Run simulation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use mcadr_cam::{ContourClass, DryRunStepKind, KerfSide, MachineProfile, PlanInput, emit_sheet, plan_program, simulate_sheet, validate_toolpath};
use mcadr_math::Vec2;
use mcadr_nest::{PartBlank, PlacedPart, Pose, SheetNest};
use mcadr_ops::FlatPiece;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn load_amada_profile() -> Result<MachineProfile, mcadr_cam::CamError> {
    MachineProfile::load_from_file(&workspace_root().join("library/cam/machines/amada-lcg3015aj-2kwt.json"))
}

fn rect_blank(id: &str, w: f64, h: f64) -> PartBlank {
    let outer = vec![
        FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(w, 0.0)),
        FlatPiece::Line(Vec2::new(w, 0.0), Vec2::new(w, h)),
        FlatPiece::Line(Vec2::new(w, h), Vec2::new(0.0, h)),
        FlatPiece::Line(Vec2::new(0.0, h), Vec2::new(0.0, 0.0)),
    ];
    let inner = vec![FlatPiece::Circle { center: Vec2::new(0.5 * w, 0.5 * h), radius: 4.0 }];
    PartBlank { id: id.into(), material: "ST37".into(), thickness: 0.8, outer, inner, bends: Vec::new() }
}

#[test]
fn incremental_safe_common_cut_grid_2x2() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = rect_blank("tile", 100.0, 80.0);
    let kerf = 0.2;
    // 2x2 grid spaced by exactly kerf (0.2 mm) -> 4 shared interior walls.
    let sheet = SheetNest {
        parts: vec![
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0, 50.0), angle_deg: 0.0, mirror: false } },
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(150.0 + kerf, 50.0), angle_deg: 0.0, mirror: false } },
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0, 130.0 + kerf), angle_deg: 0.0, mirror: false } },
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(150.0 + kerf, 130.0 + kerf), angle_deg: 0.0, mirror: false } },
        ],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };

    let program = plan_program(
        &PlanInput {
            program_name: "CC-2X2",
            parts: &[blank],
            sheets: &[sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;

    let blocks = &program.sheets[0].blocks;
    assert_eq!(blocks.len(), 4);
    for (i, b) in blocks.iter().enumerate() {
        assert_eq!(b.seq_no, (i + 1) as u32);
        assert_eq!(b.common_cut_cluster_id, Some(1), "all 4 tiles belong to cluster 1");
        // First op of every tile must be its internal hole (inner before outer/common).
        assert!(b.ops[0].class.is_inner());
    }

    // Exactly 4 shared walls in a 2x2 grid, each cut ONCE with center kerf (G40).
    let common_ops: Vec<_> = blocks.iter().flat_map(|b| &b.ops).filter(|op| op.class == ContourClass::CommonLine).collect();
    assert_eq!(common_ops.len(), 4, "2x2 grid must have exactly 4 single-cut shared walls");
    assert!(common_ops.iter().all(|op| op.kerf_side == KerfSide::Center));

    let validated = validate_toolpath(program, &profile)?;
    let nc = emit_sheet(&validated, 0, &profile)?;
    assert!(nc.contains("(PART tile CLUSTER 1)\r\n"));
    assert!(nc.contains("G00G40X"), "common-line cuts must use center kerf G40");

    let trace = simulate_sheet(&validated, 0)?;
    assert_eq!(trace.stats.part_count, 4);
    assert_eq!(trace.stats.common_cut_count, 4);
    assert!(trace.steps.iter().any(|s| s.kind == DryRunStepKind::CutCommonLine));
    Ok(())
}

#[test]
fn common_cut_respects_max_cluster_size() -> Result<(), Box<dyn std::error::Error>> {
    let mut profile = load_amada_profile()?;
    profile.common_cut.max_cluster_size = 3;
    let blank = rect_blank("strip", 60.0, 150.0);
    let kerf = 0.2;
    let parts_placed: Vec<PlacedPart> = (0..6)
        .map(|i| PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0 + (i as f64) * (60.0 + kerf), 50.0), angle_deg: 0.0, mirror: false } })
        .collect();
    let sheet = SheetNest { parts: parts_placed, bridges: Vec::new(), suppressed_bridges: Vec::new() };

    let program = plan_program(
        &PlanInput {
            program_name: "CC-SPLIT",
            parts: &[blank],
            sheets: &[sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;

    let clusters: BTreeSet<Option<u32>> = program.sheets[0].blocks.iter().map(|b| b.common_cut_cluster_id).collect();
    assert_eq!(clusters, BTreeSet::from([Some(1), Some(2)]), "6 strips with max_cluster_size=3 must split into 2 clusters");
    let validated = validate_toolpath(program, &profile)?;
    assert!(!validated.report().has_errors());
    Ok(())
}

#[test]
fn smart_lead_in_shortens_in_tight_margin() -> Result<(), Box<dyn std::error::Error>> {
    let mut profile = load_amada_profile()?;
    profile.tip_up.enabled = false;
    // Place a 200x200 part inside a 212.0x212.0 sheet with 5.0 mm edge margins:
    // effective safe area is [5..207] x [5..207]. Part occupies [6..206] x [6..206], leaving only
    // 1.0 mm clearance on all 4 sides. Nominal outer lead-in is 2.0 mm, min is 0.8 mm -> must shorten!
    let blank = rect_blank("tight", 200.0, 200.0);
    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(6.0, 6.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let program = plan_program(
        &PlanInput {
            program_name: "TIGHT-LEAD",
            parts: &[blank],
            sheets: &[sheet],
            sheet_width: 212.0,
            sheet_height: 212.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    let outer = program.sheets[0].blocks[0].ops.last().ok_or("missing outer op")?;
    let lead = outer.lead_in.as_ref().ok_or("missing lead_in")?;
    assert!(lead.length < 1.5, "lead-in should have shortened below nominal 2.0 mm, got {}", lead.length);

    let validated = validate_toolpath(program, &profile)?;
    assert!(!validated.report().has_errors());
    Ok(())
}

#[test]
fn tip_up_auto_micro_joint_and_warning() -> Result<(), Box<dyn std::error::Error>> {
    let mut profile = load_amada_profile()?;
    // 40x60 mm part is inside default tip-up danger range [15..120 mm].
    let blank = rect_blank("small_bracket", 40.0, 60.0);
    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };

    // 1. With tip_up.enabled = true -> auto micro-joint added, no TIP_UP_RISK warning.
    profile.tip_up.enabled = true;
    let prog_protected = plan_program(
        &PlanInput {
            program_name: "TIPUP-ON",
            parts: std::slice::from_ref(&blank),
            sheets: std::slice::from_ref(&sheet),
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    let outer = prog_protected.sheets[0].blocks[0].ops.last().ok_or("missing outer")?;
    assert_eq!(outer.micro_joints.len(), 1, "expected 1 auto tip-up micro-joint");
    let validated_ok = validate_toolpath(prog_protected, &profile)?;
    assert!(!validated_ok.report().issues.iter().any(|i| i.code == "TIP_UP_RISK"));

    // 2. With tip_up.enabled = false -> 0 micro-joints, TIP_UP_RISK warning emitted.
    profile.tip_up.enabled = false;
    let prog_unprotected = plan_program(
        &PlanInput {
            program_name: "TIPUP-OFF",
            parts: &[blank],
            sheets: &[sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    let validated_warn = validate_toolpath(prog_unprotected, &profile)?;
    assert!(validated_warn.report().issues.iter().any(|i| i.code == "TIP_UP_RISK"));
    Ok(())
}

#[test]
fn dry_run_trace_and_rapids_are_deterministic() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = rect_blank("part_a", 150.0, 150.0);
    let sheet = SheetNest {
        parts: vec![
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0, 50.0), angle_deg: 0.0, mirror: false } },
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(300.0, 50.0), angle_deg: 0.0, mirror: false } },
            PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0, 300.0), angle_deg: 0.0, mirror: false } },
        ],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let prog = plan_program(
        &PlanInput {
            program_name: "DRYRUN",
            parts: &[blank],
            sheets: &[sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    assert!(!prog.sheets[0].rapids.is_empty());
    let validated = validate_toolpath(prog, &profile)?;
    let trace = simulate_sheet(&validated, 0)?;
    assert_eq!(trace.stats.part_count, 3);
    assert!(trace.stats.cut_length_mm > 1500.0);
    assert!(trace.stats.rapid_length_mm > 100.0);
    assert!(trace.stats.pierce_count >= 6);
    Ok(())
}
