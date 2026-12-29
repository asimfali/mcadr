//! Stage 1 integration, validation and determinism tests for `mcadr-cam`.

use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI};
use std::path::PathBuf;

use mcadr_cam::{CamError, ContourClass, CutGeometry, CutSegment, MachineProfile, PlanInput, emit_sheet, plan_program, validate_toolpath};
use mcadr_math::Vec2;
use mcadr_nest::{
    Bridge, BridgesProfile, CassetteProfile, DxfProfile, FillMode, NestProfile, PartBlank, PlacedPart, Pose, RotationProfile, SheetNest,
    SheetProfile, Weights, nest,
};
use mcadr_ops::FlatPiece;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn load_amada_profile() -> Result<MachineProfile, CamError> {
    MachineProfile::load_from_file(&workspace_root().join("library/cam/machines/amada-lcg3015aj-2kwt.json"))
}

fn load_hsg_profile() -> Result<MachineProfile, CamError> {
    MachineProfile::load_from_file(&workspace_root().join("library/cam/machines/hsg-cypcut.json"))
}

/// A rounded 80x120 mm plate with R2 corners and two R4.5 mm circular holes (modeled after 3196---1 Amada.NC).
fn sample_bracket_blank(id: &str) -> PartBlank {
    let r = 2.0;
    let w = 80.0;
    let h = 120.0;
    let outer = vec![
        FlatPiece::Line(Vec2::new(r, 0.0), Vec2::new(w - r, 0.0)),
        FlatPiece::Arc { center: Vec2::new(w - r, r), radius: r, start: -FRAC_PI_2, end: 0.0 },
        FlatPiece::Line(Vec2::new(w, r), Vec2::new(w, h - r)),
        FlatPiece::Arc { center: Vec2::new(w - r, h - r), radius: r, start: 0.0, end: FRAC_PI_2 },
        FlatPiece::Line(Vec2::new(w - r, h), Vec2::new(r, h)),
        FlatPiece::Arc { center: Vec2::new(r, h - r), radius: r, start: FRAC_PI_2, end: PI },
        FlatPiece::Line(Vec2::new(0.0, h - r), Vec2::new(0.0, r)),
        FlatPiece::Arc { center: Vec2::new(r, r), radius: r, start: PI, end: 1.5 * PI },
    ];
    let inner =
        vec![FlatPiece::Circle { center: Vec2::new(40.0, 40.0), radius: 4.5 }, FlatPiece::Circle { center: Vec2::new(40.0, 80.0), radius: 4.5 }];
    PartBlank { id: id.into(), material: "ST37".into(), thickness: 0.8, outer, inner, bends: Vec::new() }
}

#[test]
fn load_library_machine_profiles() -> Result<(), CamError> {
    let amada = load_amada_profile()?;
    assert_eq!(amada.id, "amada-lcg3015aj-2kwt");
    assert_eq!(amada.machine_code, "LCG3015AJ-2KWT");
    assert_eq!(amada.clamp_zones.len(), 4);
    let tech = amada.find_material("st37", 0.8)?;
    assert_eq!(tech.controller_table, "ST37G-A1S-0.8");
    assert_eq!(tech.condition_for(ContourClass::InnerSmall)?, "E002");
    assert_eq!(tech.condition_for(ContourClass::Outer)?, "E003");

    let hsg = load_hsg_profile()?;
    assert_eq!(hsg.id, "hsg-cypcut");
    let hsg_tech = hsg.find_material("Ocinkovka", 1.5)?;
    assert_eq!(hsg_tech.condition_for(ContourClass::Outer)?, "1");
    Ok(())
}

#[test]
fn end_to_end_nest_plan_validate_emit_amada_nc() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = sample_bracket_blank("bracket_01");
    let nest_profile = NestProfile {
        sheet: SheetProfile { width: 2500.0, height: 1250.0, margin: 15.0 },
        gap: 8.0,
        kerf: 0.2,
        bridges: BridgesProfile::default(),
        rotation: RotationProfile::default(),
        cassette: CassetteProfile::default(),
        fill: FillMode::default(),
        weights: Weights::default(),
        dxf: DxfProfile::default(),
    };

    let nested = nest(std::slice::from_ref(&blank), &[4], &nest_profile).map_err(|e| format!("nest failed: {e}"))?;
    assert_eq!(nested.sheets.len(), 1);

    let input = PlanInput {
        program_name: "3196---1",
        parts: &[blank],
        sheets: &nested.sheets,
        sheet_width: 2500.0,
        sheet_height: 1250.0,
        material: "ST37",
        thickness: 0.8,
        source_hashes: BTreeMap::from([("bracket_01".into(), "abc123".into())]),
    };

    let program = plan_program(&input, &profile)?;
    assert_eq!(program.sheets.len(), 1);
    assert_eq!(program.sheets[0].blocks.len(), 4);
    assert_eq!(program.content_hash.len(), 64);

    let validated = validate_toolpath(program, &profile)?;
    assert!(!validated.report().has_errors());

    let nc = emit_sheet(&validated, 0, &profile)?;
    assert!(nc.contains("\r\n"), "Amada NC must use CRLF line endings");
    assert!(nc.contains("(PR/3196---1)\r\n"));
    assert!(nc.contains("(MC/LCG3015AJ-2KWT)\r\n"));
    assert!(nc.contains("(MA/1.00226-0.8)\r\n"));
    assert!(nc.contains("(WK/    0.80T 2500.00X 1250.00)\r\n"));
    assert!(nc.contains("(CL/  225.00  685.00 1810.00 2405.00)\r\n"));
    assert!(nc.contains("M102(ST37G-A1S-0.8)\r\n"));
    assert!(nc.contains("G90G92X3070.Y1550."));
    assert!(nc.contains("M100\r\n"));
    assert!(nc.contains("N0001\r\n"));
    assert!(nc.contains("N0004\r\n"));
    assert!(nc.contains("E002\r\n"));
    assert!(nc.contains("G112X"));
    assert!(nc.contains("I4.5Q1.K180.\r\n"));
    assert!(nc.contains("E003\r\n"));
    assert!(nc.contains("G00G42X"));
    assert!(nc.contains("G03X"));
    assert!(nc.contains("R2.\r\n"));
    assert!(nc.contains("M103\r\n"));
    assert!(nc.contains("M104\r\n"));
    assert!(nc.contains("G00G40\r\n"));
    assert!(nc.ends_with("M101\r\nG50\r\n"));

    // Verify E002 (holes) comes before E003 (outer) in block N0001.
    let n1 = nc.find("N0001\r\n").ok_or("missing N0001")?;
    let n2 = nc.find("N0002\r\n").ok_or("missing N0002")?;
    let block1 = &nc[n1..n2];
    let e2 = block1.find("E002\r\n").ok_or("missing E002 in N0001")?;
    let e3 = block1.find("E003\r\n").ok_or("missing E003 in N0001")?;
    assert!(e2 < e3, "holes must be cut before outer contour");
    Ok(())
}

#[test]
fn micro_joint_splits_outer_contour_in_amada_nc() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = sample_bracket_blank("bracket_mj");
    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: vec![Bridge { from: Vec2::new(100.0, 159.8), to: Vec2::new(100.0, 160.2), parts: vec![0] }],
        suppressed_bridges: Vec::new(),
    };
    let input = PlanInput {
        program_name: "MJ-TEST",
        parts: &[blank],
        sheets: &[sheet],
        sheet_width: 2500.0,
        sheet_height: 1250.0,
        material: "ST37",
        thickness: 0.8,
        source_hashes: BTreeMap::new(),
    };
    let program = plan_program(&input, &profile)?;
    let outer = program.sheets[0].blocks[0].ops.last().ok_or("missing outer op")?;
    assert_eq!(outer.micro_joints.len(), 1);
    assert!((outer.micro_joints[0].width - 0.4).abs() < 1e-6);

    let validated = validate_toolpath(program, &profile)?;
    let nc = emit_sheet(&validated, 0, &profile)?;
    // One micro-joint splits the outer contour into 2 chains -> 2 M103/M104 pairs.
    assert_eq!(nc.matches("M103\r\n").count(), 2);
    assert_eq!(nc.matches("M104\r\n").count(), 2);
    Ok(())
}

#[test]
fn semicircular_arcs_collapse_to_exact_circle_g112() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let mut blank = sample_bracket_blank("two_arcs");
    blank.inner = vec![
        FlatPiece::Arc { center: Vec2::new(40.0, 60.0), radius: 5.0, start: 0.0, end: PI },
        FlatPiece::Arc { center: Vec2::new(40.0, 60.0), radius: 5.0, start: PI, end: 2.0 * PI },
    ];
    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let input = PlanInput {
        program_name: "ARC-COLLAPSE",
        parts: &[blank],
        sheets: &[sheet],
        sheet_width: 2500.0,
        sheet_height: 1250.0,
        material: "ST37",
        thickness: 0.8,
        source_hashes: BTreeMap::new(),
    };
    let program = plan_program(&input, &profile)?;
    assert!(matches!(program.sheets[0].blocks[0].ops[0].geometry, CutGeometry::Circle { radius, .. } if (radius - 5.0).abs() < 1e-6));
    let validated = validate_toolpath(program, &profile)?;
    let nc = emit_sheet(&validated, 0, &profile)?;
    assert!(nc.contains("G112X140.Y160.I5.Q1.K180.\r\n"));
    Ok(())
}

#[test]
fn validate_catches_bounds_clamp_topology_and_gouge() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = sample_bracket_blank("v_part");

    // 1. Out of bounds (margin violation at X=1.0 < left margin 5.0).
    let oob_sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(1.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let oob_prog = plan_program(
        &PlanInput {
            program_name: "OOB",
            parts: std::slice::from_ref(&blank),
            sheets: &[oob_sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    let Err(CamError::ValidationFailed(report)) = validate_toolpath(oob_prog, &profile) else {
        return Err("expected WORK_AREA_BOUNDS validation failure".into());
    };
    assert!(report.issues.iter().any(|i| i.code == "WORK_AREA_BOUNDS"));

    // 2. Clamp zone collision (put clamp right over part).
    let mut clamp_profile = profile.clone();
    clamp_profile.clamp_zones[0].y_min = 90.0;
    clamp_profile.clamp_zones[0].y_max = 130.0;
    let clamp_sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(180.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let clamp_prog = plan_program(
        &PlanInput {
            program_name: "CLAMP",
            parts: std::slice::from_ref(&blank),
            sheets: &[clamp_sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &clamp_profile,
    )?;
    let Err(CamError::ValidationFailed(report)) = validate_toolpath(clamp_prog, &clamp_profile) else {
        return Err("expected CLAMP_ZONE_COLLISION validation failure".into());
    };
    assert!(report.issues.iter().any(|i| i.code == "CLAMP_ZONE_COLLISION"));

    // 3. Topology order violation (manually swap outer before inner).
    let ok_sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let mut bad_order = plan_program(
        &PlanInput {
            program_name: "ORDER",
            parts: std::slice::from_ref(&blank),
            sheets: &[ok_sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    bad_order.sheets[0].blocks[0].ops.reverse();
    let Err(CamError::ValidationFailed(report)) = validate_toolpath(bad_order, &profile) else {
        return Err("expected TOPOLOGY_ORDER validation failure".into());
    };
    assert!(report.issues.iter().any(|i| i.code == "TOPOLOGY_ORDER"));

    // 4. Invalid arc radius.
    let ok_sheet2 = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let mut bad_arc = plan_program(
        &PlanInput {
            program_name: "ARC",
            parts: &[blank],
            sheets: &[ok_sheet2],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    )?;
    if let Some(outer) = bad_arc.sheets[0].blocks[0].ops.last_mut()
        && let CutGeometry::Path { segments, .. } = &mut outer.geometry
    {
        for seg in segments {
            if let CutSegment::Arc { radius, .. } = seg {
                *radius = 999.0;
                break;
            }
        }
    }
    let Err(CamError::ValidationFailed(report)) = validate_toolpath(bad_arc, &profile) else {
        return Err("expected ARC_INVALID validation failure".into());
    };
    assert!(report.issues.iter().any(|i| i.code == "ARC_INVALID"));
    Ok(())
}

#[test]
fn honest_refusal_for_spline_and_open_contour() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let spline_blank = PartBlank {
        id: "spline_part".into(),
        material: "ST37".into(),
        thickness: 0.8,
        outer: vec![FlatPiece::Spline {
            degree: 2,
            control_points: vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(20.0, 0.0)],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        }],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let sheet = SheetNest {
        parts: vec![PlacedPart { part: 0, pose: Pose { offset: Vec2::new(100.0, 100.0), angle_deg: 0.0, mirror: false } }],
        bridges: Vec::new(),
        suppressed_bridges: Vec::new(),
    };
    let res = plan_program(
        &PlanInput {
            program_name: "SPLINE",
            parts: &[spline_blank],
            sheets: std::slice::from_ref(&sheet),
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    );
    assert!(matches!(res, Err(CamError::Unsupported(_))));

    let open_blank = PartBlank {
        id: "open_part".into(),
        material: "ST37".into(),
        thickness: 0.8,
        outer: vec![FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(50.0, 0.0)), FlatPiece::Line(Vec2::new(50.0, 0.0), Vec2::new(50.0, 50.0))],
        inner: Vec::new(),
        bends: Vec::new(),
    };
    let res2 = plan_program(
        &PlanInput {
            program_name: "OPEN",
            parts: &[open_blank],
            sheets: &[sheet],
            sheet_width: 2500.0,
            sheet_height: 1250.0,
            material: "ST37",
            thickness: 0.8,
            source_hashes: BTreeMap::new(),
        },
        &profile,
    );
    assert!(matches!(res2, Err(CamError::Degenerate(_))));
    Ok(())
}

#[test]
fn determinism_c4_single_vs_multi_thread() -> Result<(), Box<dyn std::error::Error>> {
    let profile = load_amada_profile()?;
    let blank = sample_bracket_blank("det_part");
    let sheets: Vec<SheetNest> = (0..4)
        .map(|s| SheetNest {
            parts: vec![
                PlacedPart { part: 0, pose: Pose { offset: Vec2::new(50.0, 50.0 + (s as f64) * 5.0), angle_deg: 0.0, mirror: false } },
                PlacedPart { part: 0, pose: Pose { offset: Vec2::new(200.0, 50.0), angle_deg: 90.0, mirror: false } },
                PlacedPart { part: 0, pose: Pose { offset: Vec2::new(400.0, 200.0), angle_deg: 180.0, mirror: false } },
            ],
            bridges: Vec::new(),
            suppressed_bridges: Vec::new(),
        })
        .collect();

    let run_with_threads = |threads: usize| -> Result<(String, Vec<String>), CamError> {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| CamError::Io(e.to_string()))?;
        pool.install(|| {
            let input = PlanInput {
                program_name: "DET-C4",
                parts: std::slice::from_ref(&blank),
                sheets: &sheets,
                sheet_width: 2500.0,
                sheet_height: 1250.0,
                material: "ST37",
                thickness: 0.8,
                source_hashes: BTreeMap::from([("det_part".into(), "hash01".into())]),
            };
            let prog = plan_program(&input, &profile)?;
            let hash = prog.content_hash.clone();
            let validated = validate_toolpath(prog, &profile)?;
            let mut ncs = Vec::with_capacity(sheets.len());
            for i in 0..sheets.len() {
                ncs.push(emit_sheet(&validated, i, &profile)?);
            }
            Ok((hash, ncs))
        })
    };

    let (hash1, nc1) = run_with_threads(1)?;
    let (hash4, nc4) = run_with_threads(4)?;
    assert_eq!(hash1, hash4, "CAM IR hash must be identical on 1 vs 4 threads");
    assert_eq!(nc1, nc4, "Emitted NC must be byte-for-byte identical on 1 vs 4 threads");
    Ok(())
}
