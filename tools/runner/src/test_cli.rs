use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::process::{Command, ExitCode};

use od_isa::execute::{
    AddpdControls, AddpdMemoryRaxUnmaskedControls, AddpsControls, AddpsMemoryRaxUnmaskedControls,
    AddsdControls, AddsdMemoryRaxControls, AddsdMemoryRaxUnmaskedControls, AddssControls,
    AddssMemoryRaxControls, AddssMemoryRaxUnmaskedControls, ComissMemoryRaxControls,
    Cvtpd2dqMemoryControls, Cvtpd2dqMemoryUnmaskedControls, Cvtpd2piControls, Cvtpd2psControls,
    Cvtpd2psMemoryControls, Cvtpi2pdControls, Cvtpi2psControls, Cvtps2dqMemoryControls,
    Cvtps2dqMemoryUnmaskedControls, Cvtps2pdMemoryControls, Cvtsd2ssControls,
    Cvtsd2ssMemoryControls, Cvtss2sdMemoryControls, Cvttpd2dqControls, Cvttpd2dqMemoryControls,
    Cvttpd2dqMemoryUnmaskedControls, Cvttps2dqControls, Cvttps2dqMemoryControls,
    Cvttps2dqMemoryUnmaskedControls, Cvttss2siRegistersControls, DivpdControls,
    DivpdMemoryRaxUnmaskedControls, DivpsControls, DivpsMemoryRaxUnmaskedControls, DivsdControls,
    DivsdMemoryRaxControls, DivsdMemoryRaxUnmaskedControls, DivssControls, DivssMemoryRaxControls,
    MulpdControls, MulpdMemoryRaxUnmaskedControls, MulpsControls, MulpsMemoryRaxUnmaskedControls,
    MulsdControls, MulsdMemoryRaxUnmaskedControls, MulssControls, MulssMemoryRaxUnmaskedControls,
    SqrtpdControls, SqrtpdMemoryRaxUnmaskedControls, SqrtpsControls, SqrtsdControls,
    SqrtsdMemoryRaxUnmaskedControls, SqrtssControls, SqrtssMemoryRaxUnmaskedControls,
    SubpdControls, SubpdMemoryRaxUnmaskedControls, SubpsControls, SubpsMemoryRaxUnmaskedControls,
    SubsdControls, SubsdMemoryRaxControls, SubsdMemoryRaxUnmaskedControls, SubssControls,
    SubssMemoryRaxUnmaskedControls, UcomisdMemoryRaxControls, UcomissMemoryRaxControls,
    run_with_addpd_memory_rax_controls, run_with_addpd_memory_rax_unmasked_controls,
    run_with_addpd_register_controls, run_with_addps_memory_rax_unmasked_controls,
    run_with_addps_register_controls, run_with_addsd_memory_rax_controls,
    run_with_addsd_memory_rax_unmasked_controls, run_with_addsd_register_controls,
    run_with_addss_memory_rax_controls, run_with_addss_memory_rax_unmasked_controls,
    run_with_addss_register_controls, run_with_cvtpd2dq_memory_controls,
    run_with_cvtpd2dq_memory_unmasked_controls, run_with_cvtpd2dq_register_controls,
    run_with_cvtpd2pi_mm0_memory_rax_controls, run_with_cvtpd2pi_mm0_xmm1_controls,
    run_with_cvtpd2ps_memory_controls, run_with_cvtpd2ps_register_controls,
    run_with_cvtpi2pd_memory_controls, run_with_cvtpi2pd_xmm0_mm1_controls,
    run_with_cvtpi2ps_memory_controls, run_with_cvtpi2ps_xmm0_mm1_controls,
    run_with_cvtps2dq_memory_controls, run_with_cvtps2dq_memory_unmasked_controls,
    run_with_cvtps2pd_memory_controls, run_with_cvtps2pi_mm0_memory_rax_controls,
    run_with_cvtps2pi_mm0_xmm1_controls, run_with_cvtsd2ss_memory_controls,
    run_with_cvtsd2ss_register_controls, run_with_cvtss2sd_memory_controls,
    run_with_cvttpd2dq_memory_controls, run_with_cvttpd2dq_memory_unmasked_controls,
    run_with_cvttpd2dq_register_controls, run_with_cvttpd2pi_mm0_memory_rax_controls,
    run_with_cvttpd2pi_mm0_xmm1_controls, run_with_cvttps2dq_memory_controls,
    run_with_cvttps2dq_memory_unmasked_controls, run_with_cvttps2dq_register_controls,
    run_with_cvttps2pi_mm0_memory_rax_controls, run_with_cvttps2pi_mm0_xmm1_controls,
    run_with_cvttsd2si_registers_controls, run_with_cvttss2si_registers_controls,
    run_with_divpd_memory_rax_controls, run_with_divpd_memory_rax_unmasked_controls,
    run_with_divpd_register_controls, run_with_divps_memory_rax_unmasked_controls,
    run_with_divps_register_controls, run_with_divsd_memory_rax_controls,
    run_with_divsd_memory_rax_unmasked_controls, run_with_divsd_register_controls,
    run_with_divss_memory_rax_controls, run_with_divss_register_controls,
    run_with_maxps_memory_rax_controls, run_with_minps_memory_rax_controls,
    run_with_minps_memory_unmasked_rax_controls, run_with_mulpd_memory_rax_controls,
    run_with_mulpd_memory_rax_unmasked_controls, run_with_mulpd_register_controls,
    run_with_mulps_memory_rax_unmasked_controls, run_with_mulps_register_controls,
    run_with_mulsd_memory_rax_controls, run_with_mulsd_memory_rax_unmasked_controls,
    run_with_mulsd_register_controls, run_with_mulss_memory_rax_controls,
    run_with_mulss_memory_rax_unmasked_controls, run_with_mulss_register_controls,
    run_with_sqrtpd_memory_rax_controls, run_with_sqrtpd_memory_rax_unmasked_controls,
    run_with_sqrtpd_register_controls, run_with_sqrtps_memory_rax_controls,
    run_with_sqrtps_memory_rax_unmasked_controls, run_with_sqrtps_register_controls,
    run_with_sqrtsd_memory_rax_controls, run_with_sqrtsd_memory_rax_unmasked_controls,
    run_with_sqrtsd_register_controls, run_with_sqrtss_memory_rax_controls,
    run_with_sqrtss_memory_rax_unmasked_controls, run_with_sqrtss_register_controls,
    run_with_subpd_memory_rax_controls, run_with_subpd_memory_rax_unmasked_controls,
    run_with_subpd_register_controls, run_with_subps_memory_rax_unmasked_controls,
    run_with_subps_register_controls, run_with_subsd_memory_rax_controls,
    run_with_subsd_memory_rax_unmasked_controls, run_with_subsd_register_controls,
    run_with_subss_memory_rax_controls, run_with_subss_memory_rax_unmasked_controls,
    run_with_subss_register_controls,
};
use od_isa::{CpuState, ExecutionResult, interpret};
use od_testkit::branch_reducer::{
    BRANCH_ORACLE_VERSION, BRANCH_REDUCER_DEFAULT_BUDGET, BRANCH_REDUCER_MAX_BUDGET,
    BRANCH_REDUCER_VERSION, BranchReductionStop, branch_oracle,
    reduce_branch_fixture_with_input_digest,
};
use od_testkit::case::{Fixture, LoadedFixture};
use od_testkit::compare::{
    CompareError, ComparisonReport, compare_results as compare_result_values,
};
use od_testkit::generate::generate_fixture;
use od_testkit::minimize::{MinimizeError, minimize_fixture as minimize_fixture_value};
use od_testkit::mov_memory_reducer::{
    MOV_MEMORY_REDUCER_DEFAULT_BUDGET, MOV_MEMORY_REDUCER_MAX_BUDGET, MOV_MEMORY_REDUCER_VERSION,
    MovMemoryReductionStop, mov_memory_oracle, reduce_mov_memory_fixture,
};
use od_testkit::native_xorpd::{
    NATIVE_XORPD_CASES_PER_SEED, NATIVE_XORPD_FIXED_SEEDS, NATIVE_XORPD_REDUCER_DEFAULT_BUDGET,
    NATIVE_XORPD_REDUCER_MAX_BUDGET, NativeXorpdCorpusManifest, NativeXorpdReductionStop,
    generate_native_xorpd_fixture, native_xorpd_case_id,
    reduce_native_xorpd_fixture_with_input_digest,
};
use od_testkit::rep_fault_reducer::{
    REP_FAULT_REDUCER_DEFAULT_BUDGET, REP_FAULT_REDUCER_MAX_BUDGET, RepFaultReductionStop,
    reduce_rep_fault_fixture,
};
use od_testkit::rep_stosb_reducer::{
    REP_STOSB_REDUCER_DEFAULT_BUDGET, REP_STOSB_REDUCER_MAX_BUDGET, RepStosbReductionStop,
    reduce_rep_stosb_fixture, rep_stosb_oracle,
};
use od_testkit::result::{
    Backend, BuildMetadata, CompletionStatus, CpuSnapshot, ExitReason, GprSnapshot,
    MachineMetadata, Observation, RESULT_SCHEMA_VERSION, RunResult,
};
use od_testkit::sqrtss_fault_reducer::{
    SQRTSS_FAULT_REDUCER_DEFAULT_BUDGET, SQRTSS_FAULT_REDUCER_MAX_CALLBACKS,
    SQRTSS_FAULT_REDUCER_VERSION, SqrtssFaultReductionStop, reduce_sqrtss_fault_fixture,
};
use od_testkit::stack_reducer::{
    STACK_REDUCER_DEFAULT_BUDGET, STACK_REDUCER_MAX_BUDGET, StackReductionStop,
    reduce_stack_fixture_with_input_digest, stack_oracle,
};
use od_testkit::v2;
use od_testkit::{HexU64, sha256_hex};

const EXIT_MISMATCH: u8 = 2;
const EXIT_INVALID_INPUT: u8 = 3;
const EXIT_UNSUPPORTED: u8 = 4;
const EXIT_HARNESS_FAILURE: u8 = 5;

const NATIVE_XORPD_WORK_DIR: &str = "work/stage2/s2-42a-xorpd";
const NATIVE_XORPD_REDUCE_WORK_DIR: &str = "work/stage2/s2-42b-xorpd";
const REP_FAULT_REDUCE_WORK_DIR: &str = "work/stage2/s2-42l-rep-fault";
const REP_STOSB_REDUCE_WORK_DIR: &str = "work/stage2/s2-42ai-rep-stosb";
const STACK_REDUCE_WORK_DIR: &str = "work/stage2/s2-42g-stack";
const BRANCH_REDUCE_WORK_DIR: &str = "work/stage2/s2-42k-branch";
const MOV_MEMORY_REDUCE_WORK_DIR: &str = "work/stage2/s2-42n-mov-memory-reducer";

pub fn reduce_branch_nops(args: &[String]) -> ExitCode {
    match reduce_branch_nops_inner(args) {
        Ok(code) => code,
        Err(error) => invalid_input(&error),
    }
}

fn reduce_branch_nops_inner(args: &[String]) -> Result<ExitCode, String> {
    use od_testkit::v2;

    let mut input_path = None;
    let mut output_dir = None;
    let mut call_budget = BRANCH_REDUCER_DEFAULT_BUDGET;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--limit" => {
                index += 1;
                call_budget = args
                    .get(index)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                index += 1;
                output_dir = Some(
                    args.get(index)
                        .ok_or("--output-dir requires a path")?
                        .clone(),
                );
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown branch reducer option: {value}"));
            }
            value if input_path.is_none() => input_path = Some(value.to_string()),
            value => return Err(format!("unexpected branch reducer argument: {value}")),
        }
        index += 1;
    }
    let input_path = input_path
        .ok_or("usage: od-runner --reduce-branch-nops <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=BRANCH_REDUCER_MAX_BUDGET).contains(&call_budget) {
        return Err(format!("--limit must be 4..={BRANCH_REDUCER_MAX_BUDGET}"));
    }
    let output_dir = output_dir.unwrap_or_else(|| {
        format!(
            "{BRANCH_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input_path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    });
    let output_relative = std::path::Path::new(&output_dir);
    validate_branch_output_dir(output_relative)?;
    let output_path = workspace_root().join(output_relative);
    let original_bytes =
        read_file_bounded(&input_path, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|error| format!("invalid strict-schema fixture: {error}"))?;
    branch_oracle(&loaded.fixture, &loaded.input_sha256)?;
    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|error| format!("could not create output parent: {error}"))?;
    fs::create_dir(&output_path)
        .map_err(|error| format!("could not create fresh output directory: {error}"))?;
    let output_path = fs::canonicalize(&output_path)
        .map_err(|error| format!("could not canonicalize output directory: {error}"))?;
    let callbacks = output_path.join("callbacks");
    fs::create_dir(&callbacks).map_err(|error| error.to_string())?;
    fs::create_dir(callbacks.join("candidates")).map_err(|error| error.to_string())?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;
    let mut sequence = 0usize;
    let mut callback_repeats = HashMap::<String, usize>::new();
    let reduction = reduce_branch_fixture_with_input_digest(
        &loaded.fixture,
        &loaded.input_sha256,
        call_budget,
        |candidate| {
            sequence += 1;
            let is_original = candidate == &loaded.fixture;
            let bytes = if is_original {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|error| error.to_string())?
            };
            let digest = sha256_hex(&bytes);
            let fixture_path = if is_original {
                std::path::PathBuf::from("original.case.json")
            } else {
                let relative = std::path::PathBuf::from("callbacks/candidates")
                    .join(format!("{digest}.case.json"));
                if !output_path.join(&relative).exists() {
                    write_new(output_path.join(&relative), &bytes)?;
                }
                relative
            };
            let repeat = callback_repeats.entry(digest.clone()).or_default();
            *repeat += 1;
            let run_result = (|| -> Result<_, String> {
                let candidate_loaded =
                    v2::Fixture::from_json(&bytes).map_err(|error| error.to_string())?;
                run_push_pop_interpreter(&candidate_loaded)
            })();
            let result = match run_result {
                Ok(result) => result,
                Err(error) => {
                    write_callback_record(
                        &callbacks,
                        sequence,
                        &serde_json::json!({
                            "sequence": sequence, "fixture_sha256": digest, "fixture": fixture_path,
                            "repeat": *repeat,
                            "backend": "interpreter", "status": "harness_error", "error": error
                        }),
                    )?;
                    return Err(error);
                }
            };
            let result_bytes = result.to_json().map_err(|error| error.to_string())?;
            let result_path = std::path::PathBuf::from("callbacks")
                .join(format!("run-{sequence:06}.result.json"));
            write_new(output_path.join(&result_path), &result_bytes)?;
            write_callback_record(
                &callbacks,
                sequence,
                &serde_json::json!({
                    "sequence": sequence, "fixture_sha256": digest, "fixture": fixture_path,
                    "repeat": *repeat,
                    "backend": "interpreter", "status": "completed", "result": result_path,
                    "result_sha256": sha256_hex(&result_bytes)
                }),
            )?;
            Ok(result)
        },
    )?;
    for (index, result) in reduction.initial_results.iter().enumerate() {
        write_new(
            output_path.join(format!("initial-{}.result.json", index + 1)),
            &result.to_json().map_err(|error| error.to_string())?,
        )?;
    }
    for (index, result) in reduction.final_results.iter().enumerate() {
        write_new(
            output_path.join(format!("final-{}.result.json", index + 1)),
            &result.to_json().map_err(|error| error.to_string())?,
        )?;
    }
    if let Some(fixture) = &reduction.reduced_fixture {
        write_new(
            output_path.join("reduced.case.json"),
            &fixture.to_json().map_err(|error| error.to_string())?,
        )?;
    }
    let expected_original_bytes = serde_json::to_vec_pretty(&reduction.expected_original)
        .map_err(|error| error.to_string())?;
    let expected_original_digest = sha256_hex(&expected_original_bytes);
    write_new(
        output_path.join("expected-original.json"),
        &expected_original_bytes,
    )?;
    let expected_reduced_digest = if let Some(expected) = &reduction.expected_reduced {
        let bytes = serde_json::to_vec_pretty(expected).map_err(|error| error.to_string())?;
        let digest = sha256_hex(&bytes);
        write_new(output_path.join("expected-reduced.json"), &bytes)?;
        Some(digest)
    } else {
        None
    };
    let runner_executable = std::env::current_exe()
        .map_err(|error| format!("could not locate current runner executable: {error}"))?
        .canonicalize()
        .map_err(|error| format!("could not canonicalize runner executable: {error}"))?
        .display()
        .to_string();
    let replay_working_directory = std::env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|error| format!("could not canonicalize replay working directory: {error}"))?
        .display()
        .to_string();
    let original_replay_argv = vec![
        runner_executable.clone(),
        "--fixture".to_string(),
        output_path.join("original.case.json").display().to_string(),
        "--engine".to_string(),
        "interpreter".to_string(),
        "--json".to_string(),
    ];
    let reduced_replay_argv = reduction.reduced_fixture.as_ref().map(|_| {
        vec![
            runner_executable.clone(),
            "--fixture".to_string(),
            output_path.join("reduced.case.json").display().to_string(),
            "--engine".to_string(),
            "interpreter".to_string(),
            "--json".to_string(),
        ]
    });
    let reducer_invocation_argv = std::env::args().collect::<Vec<_>>();
    let initial_result_digests = reduction
        .initial_results
        .iter()
        .map(|result| {
            result
                .to_json()
                .map(|bytes| sha256_hex(&bytes))
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let final_result_digests = reduction
        .final_results
        .iter()
        .map(|result| {
            result
                .to_json()
                .map(|bytes| sha256_hex(&bytes))
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let reduced_fixture_digest = reduction
        .reduced_fixture
        .as_ref()
        .map(|fixture| {
            fixture
                .to_json()
                .map(|bytes| sha256_hex(&bytes))
                .map_err(|error| error.to_string())
        })
        .transpose()?;
    let report = serde_json::json!({
        "report_version": 1,
        "reducer_version": BRANCH_REDUCER_VERSION,
        "oracle_version": BRANCH_ORACLE_VERSION,
        "profile": loaded.fixture.profile,
        "source_fixture": input_path,
        "original_sha256": sha256_hex(&original_bytes),
        "reduced_sha256": reduced_fixture_digest,
        "source_revision": local_revision_at(&workspace_root()),
        "toolchain": local_rustc_version(),
        "machine": {"host_os": std::env::consts::OS, "host_arch": std::env::consts::ARCH},
        "backend": "interpreter",
        "cost_metric": "total_nop_count",
        "result_sha256": {
            "initial": initial_result_digests,
            "final": final_result_digests,
            "expected_original": expected_original_digest,
            "expected_reduced": expected_reduced_digest
        },
        "replay": {
            "working_directory": replay_working_directory,
            "environment_overrides": {},
            "original": {"argv": original_replay_argv, "fixture": "original.case.json", "fixture_sha256": sha256_hex(&original_bytes)},
            "reduced": reduced_replay_argv.map(|argv| serde_json::json!({"argv": argv, "fixture": "reduced.case.json", "fixture_sha256": reduced_fixture_digest})),
            "reducer_argv": reducer_invocation_argv,
            "canonical_executable": runner_executable
        },
        "reduction": reduction
    });
    let report = serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?;
    write_new(output_path.join("report.json"), &report)?;
    println!(
        "branch NOP reducer: {:?}; callbacks={}; output={}",
        reduction.stop,
        reduction.actual_callbacks,
        output_path.display()
    );
    Ok(match reduction.stop {
        BranchReductionStop::UnsupportedMismatch => ExitCode::from(EXIT_UNSUPPORTED),
        BranchReductionStop::FlakyInitial
        | BranchReductionStop::FlakyCandidate
        | BranchReductionStop::CandidateBudgetExhausted
        | BranchReductionStop::CallbackError
        | BranchReductionStop::FinalConfirmationFailed => ExitCode::from(EXIT_HARNESS_FAILURE),
        _ => ExitCode::SUCCESS,
    })
}

fn validate_branch_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let components = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42k-branch"];
    if components.len() <= allowed.len()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || components
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(part, expected)| *part != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(format!(
            "--output-dir must be a new child directory under {BRANCH_REDUCE_WORK_DIR}"
        ));
    }
    let mut prefix = workspace_root();
    for component in components {
        prefix.push(component.as_os_str());
        if prefix.exists() && prefix.is_symlink() {
            return Err("--output-dir must not traverse symlinks".into());
        }
    }
    if workspace_root().join(path).exists() {
        return Err("--output-dir must not already exist".into());
    }
    Ok(())
}

pub fn generate_native_xorpd_corpus(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        return invalid_input("usage: od-runner --generate-native-xorpd-corpus");
    }
    let result = (|| -> Result<(), String> {
        let root = std::path::Path::new(NATIVE_XORPD_WORK_DIR);
        let corpus_dir = root.join("corpus");
        fs::create_dir_all(root).map_err(|error| error.to_string())?;
        fs::create_dir(&corpus_dir)
            .map_err(|error| format!("could not create generated corpus directory: {error}"))?;

        let mut case_bytes = Vec::with_capacity(
            NATIVE_XORPD_FIXED_SEEDS.len() * NATIVE_XORPD_CASES_PER_SEED as usize,
        );
        for &seed in &NATIVE_XORPD_FIXED_SEEDS {
            for sequence in 0..NATIVE_XORPD_CASES_PER_SEED {
                let fixture = generate_native_xorpd_fixture(seed, sequence);
                let bytes = fixture.to_json().map_err(|error| error.to_string())?;
                let path = corpus_dir.join(format!("{}.case.json", fixture.case_id));
                let mut output = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map_err(|error| error.to_string())?;
                output
                    .write_all(&bytes)
                    .map_err(|error| error.to_string())?;
                case_bytes.push(bytes);
            }
        }
        let manifest = NativeXorpdCorpusManifest::from_ordered_case_bytes(&case_bytes)?;
        let manifest_path = root.join("manifest.json");
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(manifest_path)
            .map_err(|error| error.to_string())?;
        output
            .write_all(&manifest.to_json()?)
            .map_err(|error| error.to_string())?;
        println!(
            "generated {} native XORPD cases; corpus_digest={}",
            manifest.case_digests.len(),
            manifest.corpus_digest
        );
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => invalid_input(&error),
    }
}

pub fn verify_native_xorpd_corpus(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        return invalid_input("usage: od-runner --verify-native-xorpd-corpus");
    }
    match verify_native_xorpd_corpus_inner() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("native XORPD corpus verification failed: {error}");
            ExitCode::from(EXIT_HARNESS_FAILURE)
        }
    }
}

fn verify_native_xorpd_corpus_inner() -> Result<(), String> {
    use od_testkit::v2;

    let root = std::path::Path::new(NATIVE_XORPD_WORK_DIR);
    let corpus_dir = root.join("corpus");
    let manifest_bytes = fs::read(root.join("manifest.json"))
        .map_err(|error| format!("missing or unreadable corpus manifest: {error}"))?;
    let manifest = NativeXorpdCorpusManifest::from_json(&manifest_bytes)?;
    let expected_count = NATIVE_XORPD_FIXED_SEEDS.len() * NATIVE_XORPD_CASES_PER_SEED as usize;
    let actual_files = fs::read_dir(&corpus_dir)
        .map_err(|error| format!("missing or unreadable corpus directory: {error}"))?
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_native_xorpd_file_count(actual_files.len(), expected_count)?;

    let mut unique_inputs = HashSet::with_capacity(expected_count);
    let mut ran_twice = 0usize;
    let mut first_replay = None;
    let mut case_index = 0usize;
    for &seed in &NATIVE_XORPD_FIXED_SEEDS {
        for sequence in 0..NATIVE_XORPD_CASES_PER_SEED {
            let case_id = native_xorpd_case_id(seed, sequence);
            let path = corpus_dir.join(format!("{case_id}.case.json"));
            let bytes =
                fs::read(&path).map_err(|error| format!("missing case {case_id}: {error}"))?;
            validate_native_xorpd_case_digest(
                &bytes,
                &manifest.case_digests[case_index],
                &case_id,
            )?;
            let loaded = v2::Fixture::from_json(&bytes)
                .map_err(|error| format!("invalid strict-schema fixture {case_id}: {error}"))?;
            if loaded.fixture.case_id != case_id
                || loaded.fixture.profile != v2::Profile::LongNativeXorpdXmm0Xmm1V1
            {
                return Err(format!("case identity or profile mismatch for {case_id}"));
            }
            let sse = loaded
                .fixture
                .initial_state
                .sse
                .as_ref()
                .ok_or_else(|| format!("missing full SSE state in {case_id}"))?;
            if !unique_inputs.insert(sse.xmm.join("")) {
                return Err(format!("duplicate XMM input contents in {case_id}"));
            }

            let first = run_native_xorpd_interpreter(&loaded)?;
            let second = run_native_xorpd_interpreter(&loaded)?;
            if first != second {
                return Err(format!("two interpreter runs differ for {case_id}"));
            }
            validate_native_xorpd_result(&loaded, &first)?;
            validate_native_xorpd_result(&loaded, &second)?;
            first_replay.get_or_insert_with(|| {
                format!(
                    "od-runner --fixture {} --engine interpreter --json",
                    path.display()
                )
            });
            ran_twice += 2;
            case_index += 1;
        }
    }

    let report = serde_json::json!({
        "report_version": 1,
        "profile": manifest.profile,
        "generator_version": manifest.generator_version,
        "corpus_digest": manifest.corpus_digest,
        "cases": expected_count,
        "interpreter_runs": ran_twice,
        "repeated_runs_per_fixture": 2,
        "comparison_scope": "all 16 GPRs, RIP, defined integer flags, all 16 XMM registers, MXCSR, retirement count, exit, exception absence, and immutable code mapping; expected XMM0 computed by test harness bytewise XOR",
        "revision": local_revision(),
        "toolchain": local_rustc_version(),
        "native": "not_run",
        "replay_command": first_replay.unwrap_or_default(),
        "physical_mac_mini": "not_run; reserved for combined final hardware batch"
    });
    let report_path = root.join("result-report.json");
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(report_path)
        .map_err(|error| format!("could not create local result report: {error}"))?;
    output
        .write_all(&serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    println!("verified {expected_count} fixtures in {ran_twice} interpreter runs; native=not_run");
    Ok(())
}

pub fn reduce_native_xorpd(args: &[String]) -> ExitCode {
    match reduce_native_xorpd_inner(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => invalid_input(&error),
    }
}

fn reduce_native_xorpd_inner(args: &[String]) -> Result<(), String> {
    use od_testkit::v2::{self, Profile};

    let mut input_path = None;
    let mut output_dir = None;
    let mut call_budget = NATIVE_XORPD_REDUCER_DEFAULT_BUDGET;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--limit" => {
                index += 1;
                let value = args.get(index).ok_or("--limit requires an integer")?;
                call_budget = value.parse().map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                index += 1;
                output_dir = Some(
                    args.get(index)
                        .ok_or("--output-dir requires a path")?
                        .clone(),
                );
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown reducer option: {value}"));
            }
            value if input_path.is_none() => input_path = Some(value.to_string()),
            value => return Err(format!("unexpected reducer argument: {value}")),
        }
        index += 1;
    }
    let input_path = input_path
        .ok_or("usage: od-runner --reduce-native-xorpd <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=NATIVE_XORPD_REDUCER_MAX_BUDGET).contains(&call_budget) {
        return Err(format!(
            "--limit must be 4..={NATIVE_XORPD_REDUCER_MAX_BUDGET}"
        ));
    }
    let output_dir = output_dir.unwrap_or_else(|| {
        format!(
            "{NATIVE_XORPD_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input_path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    });
    let output_relative = std::path::Path::new(&output_dir);
    validate_native_xorpd_output_dir(output_relative)?;
    let output_path = workspace_root().join(output_relative);

    let original_bytes =
        fs::read(&input_path).map_err(|error| format!("could not read fixture: {error}"))?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|error| format!("invalid strict-schema fixture: {error}"))?;
    if loaded.fixture.profile != Profile::LongNativeXorpdXmm0Xmm1V1 {
        return Err("reducer accepts only s2-long-native-xorpd-xmm0-xmm1-v1".into());
    }
    let reduction = reduce_native_xorpd_fixture_with_input_digest(
        &loaded.fixture,
        &loaded.input_sha256,
        call_budget,
        |candidate| {
            if candidate == &loaded.fixture {
                return run_native_xorpd_interpreter(&loaded);
            }
            let candidate_bytes = candidate.to_json().map_err(|error| error.to_string())?;
            let candidate_loaded = v2::Fixture::from_json(&candidate_bytes)
                .map_err(|error| format!("candidate fixture failed strict validation: {error}"))?;
            run_native_xorpd_interpreter(&candidate_loaded)
        },
    )?;

    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|error| format!("could not create output parent: {error}"))?;
    fs::create_dir(&output_path)
        .map_err(|error| format!("could not create fresh output directory: {error}"))?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;
    let mut initial_result_sha256 = Vec::with_capacity(reduction.initial_results.len());
    for (index, result) in reduction.initial_results.iter().enumerate() {
        let result_bytes = result.to_json().map_err(|error| error.to_string())?;
        initial_result_sha256.push(sha256_hex(&result_bytes));
        write_new(
            output_path.join(format!("initial-{}.result.json", index + 1)),
            &result_bytes,
        )?;
    }
    let mut final_result_sha256 = Vec::with_capacity(reduction.final_results.len());
    for (index, result) in reduction.final_results.iter().enumerate() {
        let result_bytes = result.to_json().map_err(|error| error.to_string())?;
        final_result_sha256.push(sha256_hex(&result_bytes));
        write_new(
            output_path.join(format!("final-{}.result.json", index + 1)),
            &result_bytes,
        )?;
    }
    let expected_original = reduction
        .initial_results
        .first()
        .map(|reference| expected_native_xorpd_oracle(&loaded, reference))
        .transpose()?;
    let expected_original_sha256 = if let Some(expected) = &expected_original {
        let expected_bytes = expected.to_json().map_err(|error| error.to_string())?;
        write_new(
            output_path.join("expected-original.result.json"),
            &expected_bytes,
        )?;
        Some(sha256_hex(&expected_bytes))
    } else {
        None
    };
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|fixture| fixture.to_json().map_err(|error| error.to_string()))
        .transpose()?;
    let mut expected_reduced_sha256 = None;
    if let Some(reduced_bytes) = &reduced_bytes {
        write_new(output_path.join("reduced.case.json"), &reduced_bytes)?;
        let reduced_loaded =
            v2::Fixture::from_json(&reduced_bytes).map_err(|error| error.to_string())?;
        if let Some(reference) = reduction.final_results.first() {
            let expected = expected_native_xorpd_oracle(&reduced_loaded, reference)?;
            let expected_bytes = expected.to_json().map_err(|error| error.to_string())?;
            write_new(
                output_path.join("expected-reduced.result.json"),
                &expected_bytes,
            )?;
            expected_reduced_sha256 = Some(sha256_hex(&expected_bytes));
        }
    }

    let replay_original = format!(
        "od-runner --fixture {} --engine interpreter --json",
        output_path.join("original.case.json").display()
    );
    let replay_reduced = reduction.reduced_fixture.as_ref().map(|_| {
        format!(
            "od-runner --fixture {} --engine interpreter --json",
            output_path.join("reduced.case.json").display()
        )
    });
    let report = serde_json::json!({
        "report_version": 1,
        "profile": "s2-long-native-xorpd-xmm0-xmm1-v1",
        "stop_reason": reduction.stop,
        "stop_detail": reduction.stop_detail,
        "source_fixture": input_path,
        "original_sha256": sha256_hex(&original_bytes),
        "reduced_sha256": reduced_bytes.as_ref().map(|bytes| sha256_hex(bytes)),
        "result_sha256": {
            "initial": initial_result_sha256,
            "final": final_result_sha256,
            "expected_original": expected_original_sha256,
            "expected_reduced": expected_reduced_sha256
        },
        "initial_fingerprint": reduction.initial_fingerprint,
        "final_fingerprint": reduction.final_fingerprint,
        "reducer": "od-testkit-native-xorpd-xmm-input-v1",
        "call_budget": call_budget,
        "actual_callbacks": reduction.actual_callbacks,
        "candidate_proposals": reduction.candidate_proposals,
        "candidate_runs": reduction.candidate_runs,
        "accepted_candidates": reduction.accepted_candidates,
        "initial_hamming_weight": reduction.initial_hamming_weight,
        "final_hamming_weight": reduction.final_hamming_weight,
        "revision": local_revision(),
        "toolchain": local_rustc_version(),
        "provenance": loaded.fixture.provenance,
        "replay_original": replay_original,
        "replay_reduced": replay_reduced,
        "native": "not_run",
        "physical_mac_mini": "not_run; reserved for combined final hardware batch",
        "synthetic_callbacks": "unit tests only; no real CPU bug or hardware evidence",
        "corpus_modified": false,
        "output_files": {
            "original_fixture": "original.case.json",
            "initial_results": reduction.initial_results.len(),
            "final_results": reduction.final_results.len(),
            "expected_original": expected_original.is_some(),
            "reduced_fixture": reduction.reduced_fixture.is_some()
        }
    });
    write_new(
        output_path.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )?;
    if reduction.stop != NativeXorpdReductionStop::NoInitialMismatch {
        println!(
            "native XORPD reducer: {:?}; callbacks={}; output={}",
            reduction.stop,
            reduction.actual_callbacks,
            output_path.display()
        );
    } else {
        println!(
            "native XORPD reducer: no_initial_mismatch; no reduced fixture; output={}",
            output_path.display()
        );
    }
    Ok(())
}

pub fn reduce_rep_fault(args: &[String]) -> ExitCode {
    match reduce_rep_fault_inner(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("REP fault reducer: {error}");
            ExitCode::from(EXIT_INVALID_INPUT)
        }
    }
}

pub fn reduce_sqrtss_fault(args: &[String]) -> ExitCode {
    match reduce_sqrtss_fault_inner(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("SQRTSS fault reducer: {error}");
            ExitCode::from(EXIT_INVALID_INPUT)
        }
    }
}

fn reduce_sqrtss_fault_inner(args: &[String]) -> Result<ExitCode, String> {
    let mut input_path = None;
    let mut output_dir = None;
    let mut call_budget = SQRTSS_FAULT_REDUCER_DEFAULT_BUDGET;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--limit" => {
                index += 1;
                call_budget = args
                    .get(index)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                index += 1;
                output_dir = Some(
                    args.get(index)
                        .ok_or("--output-dir requires a path")?
                        .clone(),
                );
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown SQRTSS fault reducer option: {value}"));
            }
            value if input_path.is_none() => input_path = Some(value.to_string()),
            value => return Err(format!("unexpected SQRTSS fault reducer argument: {value}")),
        }
        index += 1;
    }
    let input_path = input_path
        .ok_or("usage: od-runner --reduce-sqrtss-fault <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=SQRTSS_FAULT_REDUCER_MAX_CALLBACKS).contains(&call_budget) {
        return Err(format!(
            "--limit must be 4..={SQRTSS_FAULT_REDUCER_MAX_CALLBACKS}"
        ));
    }
    let output_relative = std::path::PathBuf::from(output_dir.unwrap_or_else(|| {
        format!(
            "work/stage2/s2-42o-sqrtss-fault/{}",
            std::path::Path::new(&input_path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    }));
    validate_sqrtss_fault_output_dir(&output_relative)?;
    let output_path = workspace_root().join(&output_relative);
    let original_bytes =
        read_file_bounded(&input_path, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|e| format!("invalid strict-schema fixture: {e}"))?;
    let expected_original =
        serde_json::to_vec_pretty(&od_testkit::sqrtss_fault_reducer::sqrtss_fault_oracle(
            &loaded.fixture,
            &loaded.input_sha256,
        )?)
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|e| format!("could not create output parent: {e}"))?;
    fs::create_dir(&output_path)
        .map_err(|e| format!("could not create fresh output directory: {e}"))?;
    let output_path = fs::canonicalize(&output_path).map_err(|e| e.to_string())?;
    let callbacks_dir = output_path.join("callbacks");
    let candidates_dir = callbacks_dir.join("candidates");
    let expected_candidates_dir = output_path.join("expected-candidates");
    fs::create_dir(&callbacks_dir).map_err(|e| e.to_string())?;
    fs::create_dir(&candidates_dir).map_err(|e| e.to_string())?;
    fs::create_dir(&expected_candidates_dir).map_err(|e| e.to_string())?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;
    write_new(
        output_path.join("expected-original.json"),
        &expected_original,
    )?;

    let mut sequence = 0usize;
    let mut repeats = HashMap::<String, usize>::new();
    let mut saved = HashSet::<String>::new();
    let mut saved_expected = HashSet::<String>::new();
    let reduction = reduce_sqrtss_fault_fixture(
        &loaded.fixture,
        &loaded.input_sha256,
        call_budget,
        |candidate| {
            sequence += 1;
            let is_original = candidate == &loaded.fixture;
            let bytes = if is_original {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|e| e.to_string())?
            };
            let digest = sha256_hex(&bytes);
            let fixture_rel = if is_original {
                std::path::PathBuf::from("original.case.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates").join(format!("{digest}.case.json"))
            };
            if !is_original && saved.insert(digest.clone()) {
                write_new(output_path.join(&fixture_rel), &bytes)?;
            }
            let repeat = repeats.entry(digest.clone()).or_default();
            *repeat += 1;
            let candidate_loaded = if is_original {
                loaded.clone()
            } else {
                v2::Fixture::from_json(&bytes).map_err(|e| e.to_string())?
            };
            let expected = od_testkit::sqrtss_fault_reducer::sqrtss_fault_oracle(
                &candidate_loaded.fixture,
                &candidate_loaded.input_sha256,
            )?;
            let expected_bytes = serde_json::to_vec_pretty(&expected).map_err(|e| e.to_string())?;
            let expected_rel = if is_original {
                std::path::PathBuf::from("expected-original.json")
            } else {
                std::path::PathBuf::from("expected-candidates").join(format!("{digest}.json"))
            };
            if !is_original && saved_expected.insert(digest.clone()) {
                write_new(output_path.join(&expected_rel), &expected_bytes)?;
            }
            let result = match run_sqrtss_fault_interpreter(&candidate_loaded) {
                Ok(result) => result,
                Err(error) => {
                    let record = serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_rel,"repeat":repeat,"backend":"interpreter","status":"harness_error","error":error});
                    write_callback_record(&callbacks_dir, sequence, &record)?;
                    return Err(error);
                }
            };
            let shape_error = result.validate().err().map(|e| e.to_string());
            let result_bytes = serialize_v2_result_raw(&result)?;
            let result_rel = std::path::PathBuf::from("callbacks")
                .join(format!("run-{sequence:06}.result.json"));
            write_new(output_path.join(&result_rel), &result_bytes)?;
            let record = serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_rel,"repeat":repeat,"backend":result.backend,"status":if shape_error.is_some(){"invalid_result"}else{"completed"},"validation_error":shape_error,"outcome":result.outcome,"result_sha256":sha256_hex(&result_bytes),"result":result_rel,"result_value":result,"expected_sha256":sha256_hex(&expected_bytes),"expected_result":expected_rel});
            write_callback_record(&callbacks_dir, sequence, &record)?;
            Ok(result)
        },
    )?;
    for (index, result) in reduction.initial_results.iter().enumerate() {
        write_new(
            output_path.join(format!("initial-{}.result.json", index + 1)),
            &serialize_v2_result_raw(result)?,
        )?;
    }
    for (index, result) in reduction.final_results.iter().enumerate() {
        write_new(
            output_path.join(format!("final-{}.result.json", index + 1)),
            &serialize_v2_result_raw(result)?,
        )?;
    }
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|f| f.to_json().map_err(|e| e.to_string()))
        .transpose()?;
    let mut expected_reduced_sha256 = None;
    if let Some(bytes) = &reduced_bytes {
        write_new(output_path.join("reduced.case.json"), bytes)?;
        let expected = serde_json::to_vec_pretty(
            reduction
                .expected_reduced
                .as_ref()
                .ok_or("missing reduced oracle")?,
        )
        .map_err(|e| e.to_string())?;
        expected_reduced_sha256 = Some(sha256_hex(&expected));
        write_new(output_path.join("expected-reduced.json"), &expected)?;
    }
    let runner = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let original_artifact = output_path.join("original.case.json");
    let argv_original = vec![
        runner.clone(),
        "--fixture".into(),
        original_artifact.display().to_string(),
        "--engine".into(),
        "interpreter".into(),
        "--json".into(),
    ];
    let argv_reduced = reduced_bytes.as_ref().map(|_| {
        vec![
            runner.clone(),
            "--fixture".into(),
            output_path.join("reduced.case.json").display().to_string(),
            "--engine".into(),
            "interpreter".into(),
            "--json".into(),
        ]
    });
    let fresh_replay_dir = output_relative.join("replay-fresh");
    let argv_reducer = vec![
        runner.clone(),
        "--reduce-sqrtss-fault".into(),
        original_artifact.display().to_string(),
        "--limit".into(),
        call_budget.to_string(),
        "--output-dir".into(),
        fresh_replay_dir.display().to_string(),
    ];
    let report = serde_json::json!({
        "report_version":1,"reducer":SQRTSS_FAULT_REDUCER_VERSION,"profile":"s2-long-sqrtss-registers-v1",
        "source_fixture":input_path,"source_fixture_sha256":sha256_hex(&original_bytes),"provenance":loaded.fixture.provenance,
        "source_revision":local_revision_at(&workspace_root()),"toolchain":local_rustc_version(),
        "build_metadata":reduction.initial_results.first().map(|r|&r.build),"machine_metadata":reduction.initial_results.first().map(|r|&r.machine),
        "controls":loaded.fixture.sqrtss_controls,"mxcsr_supported_bits":"0x0000ffbf","original_payload":reduction.initial_payload,"reduced_payload":reduction.final_payload,
        "stop_reason":reduction.stop,"stop_detail":reduction.stop_detail,"initial_fingerprint":reduction.initial_fingerprint,"final_fingerprint":reduction.final_fingerprint,
        "call_budget":call_budget,"actual_callbacks":reduction.actual_callbacks,"candidate_proposals":reduction.candidate_proposals,"accepted_candidates":reduction.accepted_candidates,
        "expected_original_sha256":sha256_hex(&expected_original),"expected_reduced_sha256":expected_reduced_sha256,
        "callback_results":reduction.initial_results.iter().chain(&reduction.final_results).map(|r|serialize_v2_result_raw(r).map(|b|sha256_hex(&b))).collect::<Result<Vec<_>,_>>()?,
        "replay":{"working_directory":std::env::current_dir().map_err(|e|e.to_string())?.canonicalize().map_err(|e|e.to_string())?,"argv_original":argv_original,"argv_reduced":argv_reduced,"argv_reducer_fresh_output":argv_reducer,"fresh_output_destination":fresh_replay_dir},
        "native_execution":"not_run","physical_execution":"not_run",
        "output_files":{"original_fixture":"original.case.json","expected_original":"expected-original.json","expected_candidates":"expected-candidates/","callback_journal":"callbacks/","reduced_fixture":reduced_bytes.is_some(),"expected_reduced":expected_reduced_sha256.is_some()}
    });
    write_new(
        output_path.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )?;
    println!(
        "SQRTSS fault reducer: {:?}; callbacks={}; output={}",
        reduction.stop,
        reduction.actual_callbacks,
        output_path.display()
    );
    Ok(
        if matches!(
            reduction.stop,
            SqrtssFaultReductionStop::CallbackBudgetExhausted
                | SqrtssFaultReductionStop::CallbackError
                | SqrtssFaultReductionStop::FlakyInitial
                | SqrtssFaultReductionStop::FlakyCandidate
                | SqrtssFaultReductionStop::FinalConfirmationFailed
        ) {
            ExitCode::from(EXIT_HARNESS_FAILURE)
        } else {
            ExitCode::SUCCESS
        },
    )
}

fn validate_sqrtss_fault_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let parts = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42o-sqrtss-fault"];
    if parts.len() <= allowed.len()
        || parts.iter().any(|p| !matches!(p, Component::Normal(_)))
        || parts
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(p, expected)| *p != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(
            "--output-dir must be a new child directory under work/stage2/s2-42o-sqrtss-fault"
                .into(),
        );
    }
    let mut prefix = workspace_root();
    for part in parts {
        prefix.push(part.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir contains symlink {}",
                    prefix.display()
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("could not inspect output path: {e}")),
        }
    }
    Ok(())
}

fn run_sqrtss_fault_interpreter(loaded: &v2::LoadedFixture) -> Result<v2::RunResult, String> {
    let mut memory =
        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).map_err(|e| e.to_string())?;
    Ok(execute_fixture_v2(loaded, &mut memory))
}

pub fn reduce_rep_stosb(args: &[String]) -> ExitCode {
    match reduce_rep_stosb_inner(args) {
        Ok(code) => code,
        Err(error) => invalid_input(&error),
    }
}

fn reduce_rep_stosb_inner(args: &[String]) -> Result<ExitCode, String> {
    let mut input = None;
    let mut output = None;
    let mut budget = REP_STOSB_REDUCER_DEFAULT_BUDGET;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--limit" => {
                i += 1;
                budget = args
                    .get(i)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output-dir requires a path")?.clone());
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown REP STOSB reducer option: {option}"));
            }
            value if input.is_none() => input = Some(value.to_string()),
            value => return Err(format!("unexpected REP STOSB reducer argument: {value}")),
        }
        i += 1;
    }
    if !(4..=REP_STOSB_REDUCER_MAX_BUDGET).contains(&budget) {
        return Err(format!(
            "--limit must be 4..={REP_STOSB_REDUCER_MAX_BUDGET}"
        ));
    }
    let input = input
        .ok_or("usage: od-runner --reduce-rep-stosb <fixture> [--limit N] [--output-dir DIR]")?;
    let output_relative = std::path::PathBuf::from(output.unwrap_or_else(|| {
        format!(
            "{REP_STOSB_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    }));
    validate_rep_stosb_output_dir(&output_relative)?;
    let output_path = workspace_root().join(&output_relative);
    let original_bytes = read_file_bounded(&input, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|e| format!("invalid strict-schema fixture: {e}"))?;
    let expected_bytes =
        serde_json::to_vec_pretty(&rep_stosb_oracle(&loaded.fixture, &loaded.input_sha256)?)
            .map_err(|e| e.to_string())?;
    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|e| e.to_string())?;
    fs::create_dir(&output_path).map_err(|e| format!("output must be a new directory: {e}"))?;
    let output_path = fs::canonicalize(&output_path).map_err(|e| e.to_string())?;
    let callbacks = output_path.join("callbacks");
    let candidates = callbacks.join("candidates");
    fs::create_dir(&callbacks).map_err(|e| e.to_string())?;
    fs::create_dir(&candidates).map_err(|e| e.to_string())?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;
    write_new(output_path.join("expected-original.json"), &expected_bytes)?;
    let mut sequence = 0usize;
    let mut repeats = HashMap::<String, usize>::new();
    let mut saved = HashSet::<String>::new();
    let reduction = reduce_rep_stosb_fixture(
        &loaded.fixture,
        &loaded.input_sha256,
        budget,
        |candidate| {
            sequence += 1;
            let is_original = candidate == &loaded.fixture;
            let bytes = if is_original {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|e| e.to_string())?
            };
            let digest = sha256_hex(&bytes);
            let fixture_path = if is_original {
                std::path::PathBuf::from("original.case.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates").join(format!("{digest}.case.json"))
            };
            let expected_path = if is_original {
                std::path::PathBuf::from("expected-original.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates")
                    .join(format!("{digest}.expected.json"))
            };
            let expected = serde_json::to_vec_pretty(&rep_stosb_oracle(candidate, &digest)?)
                .map_err(|e| e.to_string())?;
            if !is_original && saved.insert(digest.clone()) {
                write_new(output_path.join(&fixture_path), &bytes)?;
                write_new(output_path.join(&expected_path), &expected)?;
            }
            let repeat = repeats.entry(digest.clone()).or_default();
            *repeat += 1;
            let run = if is_original {
                run_rep_stosb_interpreter(&loaded)
            } else {
                match v2::Fixture::from_json(&bytes) {
                    Ok(candidate_loaded) => run_rep_stosb_interpreter(&candidate_loaded),
                    Err(e) => Err(format!("candidate failed strict validation: {e}")),
                }
            };
            let result = match run {
                Ok(r) => r,
                Err(error) => {
                    write_callback_record(
                        &callbacks,
                        sequence,
                        &serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_path,"repeat":repeat,"backend":"interpreter","status":"harness_error","error":error}),
                    )?;
                    return Err(error);
                }
            };
            let result_bytes = result.to_json().map_err(|e| e.to_string())?;
            let result_path = std::path::PathBuf::from("callbacks")
                .join(format!("run-{sequence:06}.result.json"));
            write_new(output_path.join(&result_path), &result_bytes)?;
            let status = if result.backend != Backend::Interpreter {
                "wrong_backend"
            } else {
                match &result.outcome {
                    v2::Outcome::StopAddress {} => "completed",
                    v2::Outcome::Unsupported { .. } => "unsupported",
                    v2::Outcome::TimedOut { .. } => "timed_out",
                    v2::Outcome::Signaled { .. } => "signaled",
                    v2::Outcome::HarnessError { .. } => "harness_error",
                    v2::Outcome::Exception {} => "exception",
                    _ => "non_stop_outcome",
                }
            };
            write_callback_record(
                &callbacks,
                sequence,
                &serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_path,"expected_sha256":sha256_hex(&expected),"expected":expected_path,"repeat":repeat,"backend":result.backend,"status":status,"outcome":result.outcome,"result_sha256":sha256_hex(&result_bytes),"result":result_path}),
            )?;
            Ok(result)
        },
    )?;
    for (label, results) in [
        ("initial", &reduction.initial_results),
        ("final", &reduction.final_results),
    ] {
        for (i, r) in results.iter().enumerate() {
            write_new(
                output_path.join(format!("{label}-{}.result.json", i + 1)),
                &r.to_json().map_err(|e| e.to_string())?,
            )?;
        }
    }
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|f| {
            if f == &loaded.fixture {
                Ok(original_bytes.clone())
            } else {
                f.to_json().map_err(|e| e.to_string())
            }
        })
        .transpose()?;
    if let Some(bytes) = &reduced_bytes {
        write_new(output_path.join("reduced.case.json"), bytes)?;
        write_new(
            output_path.join("expected-reduced.json"),
            &serde_json::to_vec_pretty(
                reduction
                    .expected_reduced
                    .as_ref()
                    .ok_or("reduced fixture lacks oracle result")?,
            )
            .map_err(|e| e.to_string())?,
        )?;
    }
    let executable = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let original_replay = vec![
        executable.clone(),
        "--fixture".into(),
        output_path.join("original.case.json").display().to_string(),
        "--engine".into(),
        "interpreter".into(),
        "--json".into(),
    ];
    let reduced_replay = reduced_bytes.as_ref().map(|_| {
        vec![
            executable.clone(),
            "--fixture".into(),
            output_path.join("reduced.case.json").display().to_string(),
            "--engine".into(),
            "interpreter".into(),
            "--json".into(),
        ]
    });
    let replay_nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let replay_reducer_output = output_relative.join(format!("replay-{replay_nonce}"));
    let reducer_argv = vec![
        executable,
        "--reduce-rep-stosb".into(),
        output_path.join("original.case.json").display().to_string(),
        "--limit".into(),
        budget.to_string(),
        "--output-dir".into(),
        replay_reducer_output.display().to_string(),
    ];
    let report = serde_json::json!({"report_version":1,"reducer":od_testkit::rep_stosb_reducer::REP_STOSB_REDUCER_VERSION,"profile":v2::PROFILE,"operation":"REP STOSB (F3 AA), Long64, count 1..=8","backend":"interpreter","stop_reason":reduction.stop,"stop_detail":reduction.stop_detail,"source_fixture":input,"original_sha256":sha256_hex(&original_bytes),"reduced_sha256":reduced_bytes.as_ref().map(|b|sha256_hex(b)),"initial_fingerprint":reduction.initial_fingerprint,"final_fingerprint":reduction.final_fingerprint,"callback_budget":budget,"actual_callbacks":reduction.actual_callbacks,"callback_records":"callbacks/","candidate_proposals":reduction.candidate_proposals,"candidate_runs":reduction.candidate_runs,"accepted_candidates":reduction.accepted_candidates,"initial_hamming_weight":reduction.initial_hamming_weight,"final_hamming_weight":reduction.final_hamming_weight,"replay":{"working_directory":std::env::current_dir().map_err(|e|e.to_string())?.canonicalize().map_err(|e|e.to_string())?,"reducer_argv":reducer_argv,"replay_reducer_output":replay_reducer_output,"original_argv":original_replay,"reduced_argv":reduced_replay},"native":"not_run"});
    write_new(
        output_path.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )?;
    println!(
        "REP STOSB interpreter reducer: {:?}; callbacks={}; {}",
        reduction.stop,
        reduction.actual_callbacks,
        output_path.display()
    );
    Ok(match reduction.stop {
        RepStosbReductionStop::Reduced
        | RepStosbReductionStop::NoReduction
        | RepStosbReductionStop::NoInitialMismatch => ExitCode::SUCCESS,
        _ => ExitCode::from(EXIT_HARNESS_FAILURE),
    })
}

fn run_rep_stosb_interpreter(loaded: &v2::LoadedFixture) -> Result<v2::RunResult, String> {
    let mut memory =
        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).map_err(|e| e.to_string())?;
    let result = execute_fixture_v2(loaded, &mut memory);
    result
        .validate_for(loaded)
        .map_err(|e| format!("invalid interpreter result: {e}"))?;
    Ok(result)
}

fn validate_rep_stosb_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let allowed = ["work", "stage2", "s2-42ai-rep-stosb"];
    let parts = path.components().collect::<Vec<_>>();
    if parts.len() <= allowed.len()
        || parts.iter().any(|p| !matches!(p, Component::Normal(_)))
        || parts
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(p, a)| *p != Component::Normal(std::ffi::OsStr::new(a)))
    {
        return Err(format!(
            "--output-dir must be a new child under {REP_STOSB_REDUCE_WORK_DIR}"
        ));
    }
    let mut prefix = workspace_root();
    for part in parts {
        prefix.push(part.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir contains symlink {}",
                    prefix.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn serialize_v2_result_raw(result: &v2::RunResult) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(result)
        .map_err(|e| format!("could not serialize raw callback result: {e}"))
}

fn reduce_rep_fault_inner(args: &[String]) -> Result<ExitCode, String> {
    let mut input_path = None;
    let mut output_dir = None;
    let mut call_budget = REP_FAULT_REDUCER_DEFAULT_BUDGET;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--limit" => {
                index += 1;
                call_budget = args
                    .get(index)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                index += 1;
                output_dir = Some(
                    args.get(index)
                        .ok_or("--output-dir requires a path")?
                        .clone(),
                );
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown REP fault reducer option: {value}"));
            }
            value if input_path.is_none() => input_path = Some(value.to_string()),
            value => return Err(format!("unexpected REP fault reducer argument: {value}")),
        }
        index += 1;
    }
    let input_path = input_path
        .ok_or("usage: od-runner --reduce-rep-fault <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=REP_FAULT_REDUCER_MAX_BUDGET).contains(&call_budget) {
        return Err(format!(
            "--limit must be 4..={REP_FAULT_REDUCER_MAX_BUDGET}"
        ));
    }
    let output_relative = std::path::PathBuf::from(output_dir.unwrap_or_else(|| {
        format!(
            "{REP_FAULT_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input_path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    }));
    validate_rep_fault_output_dir(&output_relative)?;
    let output_path = workspace_root().join(&output_relative);
    let original_bytes =
        read_file_bounded(&input_path, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|error| format!("invalid strict-schema fixture: {error}"))?;
    // Reject an unsupported profile before creating evidence artifacts.
    let expected_original = serde_json::to_vec_pretty(
        &od_testkit::rep_fault_reducer::rep_fault_oracle(&loaded.fixture, &loaded.input_sha256)?,
    )
    .map_err(|error| error.to_string())?;
    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|error| format!("could not create output parent: {error}"))?;
    fs::create_dir(&output_path)
        .map_err(|error| format!("could not create fresh output directory: {error}"))?;
    let output_path = fs::canonicalize(&output_path)
        .map_err(|error| format!("could not canonicalize output directory: {error}"))?;
    let callback_dir = output_path.join("callbacks");
    let candidates_dir = callback_dir.join("candidates");
    fs::create_dir(&callback_dir)
        .map_err(|error| format!("could not create callback evidence directory: {error}"))?;
    fs::create_dir(&candidates_dir)
        .map_err(|error| format!("could not create candidate evidence directory: {error}"))?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;
    write_new(
        output_path.join("expected-original.json"),
        &expected_original,
    )?;
    let mut callback_sequence = 0usize;
    let mut repeat_counts = HashMap::<String, usize>::new();
    let mut saved_candidates = HashSet::<String>::new();
    let reduction = reduce_rep_fault_fixture(
        &loaded.fixture,
        &loaded.input_sha256,
        call_budget,
        |candidate| {
            callback_sequence += 1;
            let is_original = candidate == &loaded.fixture;
            let bytes = if is_original {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|error| error.to_string())?
            };
            let candidate_sha256 = sha256_hex(&bytes);
            let relative = if is_original {
                std::path::PathBuf::from("original.case.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates")
                    .join(format!("{candidate_sha256}.case.json"))
            };
            if !is_original && saved_candidates.insert(candidate_sha256.clone()) {
                write_new(output_path.join(&relative), &bytes)?;
            }
            let repeat = repeat_counts.entry(candidate_sha256.clone()).or_default();
            *repeat += 1;
            let run = if is_original {
                run_rep_fault_interpreter(&loaded)
            } else {
                match v2::Fixture::from_json(&bytes) {
                    Ok(candidate_loaded) => run_rep_fault_interpreter(&candidate_loaded),
                    Err(error) => {
                        let record = serde_json::json!({"sequence":callback_sequence,"fixture_sha256":candidate_sha256,
                        "fixture":relative,"repeat":*repeat,"backend":"interpreter","status":"invalid_candidate","error":error.to_string()});
                        write_callback_record(&callback_dir, callback_sequence, &record)?;
                        return Err(format!("candidate failed strict validation: {error}"));
                    }
                }
            };
            let result = match run {
                Ok(result) => result,
                Err(error) => {
                    let record = serde_json::json!({"sequence":callback_sequence,"fixture_sha256":candidate_sha256,
                    "fixture":relative,"repeat":*repeat,"backend":"interpreter","status":"harness_error","error":error});
                    write_callback_record(&callback_dir, callback_sequence, &record)?;
                    return Err(error);
                }
            };
            let result_bytes = match result.to_json() {
                Ok(bytes) => bytes,
                Err(error) => {
                    let record = serde_json::json!({
                        "sequence": callback_sequence,
                        "fixture_sha256": candidate_sha256,
                        "fixture": relative,
                        "repeat": *repeat,
                        "backend": "interpreter",
                        "status": "invalid_result",
                        "error": error.to_string()
                    });
                    write_callback_record(&callback_dir, callback_sequence, &record)?;
                    return Err(format!(
                        "interpreter result failed strict serialization: {error}"
                    ));
                }
            };
            let result_relative = std::path::PathBuf::from("callbacks")
                .join(format!("run-{callback_sequence:06}.result.json"));
            write_new(output_path.join(&result_relative), &result_bytes)?;
            let record = serde_json::json!({"sequence":callback_sequence,"fixture_sha256":candidate_sha256,
            "fixture":relative,"repeat":*repeat,"backend":result.backend,"status":"completed",
            "outcome":result.outcome,"result_sha256":sha256_hex(&result_bytes),"result":result_relative});
            write_callback_record(&callback_dir, callback_sequence, &record)?;
            Ok(result)
        },
    )?;
    for (index, result) in reduction.initial_results.iter().enumerate() {
        write_new(
            output_path.join(format!("initial-{}.result.json", index + 1)),
            &result.to_json().map_err(|error| error.to_string())?,
        )?;
    }
    for (index, result) in reduction.final_results.iter().enumerate() {
        write_new(
            output_path.join(format!("final-{}.result.json", index + 1)),
            &result.to_json().map_err(|error| error.to_string())?,
        )?;
    }
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|fixture| rep_fault_reduced_fixture_bytes(&loaded.fixture, fixture, &original_bytes))
        .transpose()?;
    let mut expected_reduced_sha256 = None;
    if let Some(bytes) = &reduced_bytes {
        write_new(output_path.join("reduced.case.json"), bytes)?;
        let expected = serde_json::to_vec_pretty(
            reduction
                .expected_reduced
                .as_ref()
                .ok_or("missing reduced oracle")?,
        )
        .map_err(|error| error.to_string())?;
        expected_reduced_sha256 = Some(sha256_hex(&expected));
        write_new(output_path.join("expected-reduced.json"), &expected)?;
    }
    let runner = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .canonicalize()
        .map_err(|error| error.to_string())?
        .display()
        .to_string();
    let original_artifact = output_path.join("original.case.json");
    let reduced_artifact = output_path.join("reduced.case.json");
    let argv_original = vec![
        runner.clone(),
        "--fixture".into(),
        original_artifact.display().to_string(),
        "--engine".into(),
        "interpreter".into(),
        "--json".into(),
    ];
    let argv_reduced = reduced_bytes.as_ref().map(|_| {
        vec![
            runner.clone(),
            "--fixture".into(),
            reduced_artifact.display().to_string(),
            "--engine".into(),
            "interpreter".into(),
            "--json".into(),
        ]
    });
    let argv_reducer = vec![
        runner.clone(),
        "--reduce-rep-fault".into(),
        input_path.clone(),
        "--limit".into(),
        call_budget.to_string(),
        "--output-dir".into(),
        output_relative.display().to_string(),
    ];
    let command = |argv: &[String]| {
        argv.iter()
            .map(|argument| shell_quote(argument))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let report = serde_json::json!({
        "report_version":1,"reducer":od_testkit::rep_fault_reducer::REP_FAULT_REDUCER_VERSION,
        "profile":"s2-long-integer-v1","source_fixture":input_path,"original_sha256":sha256_hex(&original_bytes),
        "provenance":loaded.fixture.provenance,"revision":local_revision_at(&workspace_root()),
        "toolchain":local_rustc_version(),
        "build_metadata":reduction.initial_results.first().map(|result| &result.build),
        "machine_metadata":reduction.initial_results.first().map(|result| &result.machine),
        "build_options":{"profile":reduction.initial_results.first().map(|result| &result.build.profile),
            "target":reduction.initial_results.first().map(|result| &result.build.target),
            "features":"workspace defaults; runner does not expose an active feature list",
            "rustflags":"unavailable from runner result"},
        "reduced_sha256":reduced_bytes.as_ref().map(|bytes|sha256_hex(bytes)),"stop_reason":reduction.stop,
        "stop_detail":reduction.stop_detail,"initial_fingerprint":reduction.initial_fingerprint,
        "final_fingerprint":reduction.final_fingerprint,"call_budget":call_budget,
        "actual_callbacks":reduction.actual_callbacks,"callback_records":callback_sequence,
        "candidate_fixtures_saved":saved_candidates.len(),"candidate_proposals":reduction.candidate_proposals,
        "candidate_runs":reduction.candidate_runs,"accepted_candidates":reduction.accepted_candidates,
        "initial_hamming_weight":reduction.initial_hamming_weight,"final_hamming_weight":reduction.final_hamming_weight,
        "expected_original_sha256":sha256_hex(&expected_original),"expected_reduced_sha256":expected_reduced_sha256,
        "result_sha256":{"initial":reduction.initial_results.iter().map(|result|result.to_json().map(|bytes|sha256_hex(&bytes))).collect::<Result<Vec<_>,_>>().map_err(|error|error.to_string())?,
            "final":reduction.final_results.iter().map(|result|result.to_json().map(|bytes|sha256_hex(&bytes))).collect::<Result<Vec<_>,_>>().map_err(|error|error.to_string())?},
        "replay":{"working_directory":std::env::current_dir().map_err(|error|error.to_string())?.canonicalize().map_err(|error|error.to_string())?,
            "argv_original":argv_original,"command_original":command(&argv_original),
            "argv_reduced":argv_reduced,"command_reduced":argv_reduced.as_ref().map(|argv|command(argv)),
            "argv_reducer":argv_reducer,"command_reducer":command(&argv_reducer)},
        "native":"not_run","physical_hardware":"not_run",
        "output_files":{"original_fixture":"original.case.json","initial_results":reduction.initial_results.len(),
            "final_results":reduction.final_results.len(),"callback_evidence":"callbacks/","expected_original":true,
            "reduced_fixture":reduced_bytes.is_some(),"expected_reduced":expected_reduced_sha256.is_some()}
    });
    write_new(
        output_path.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )?;
    println!(
        "REP fault reducer: {:?}; callbacks={}; output={}",
        reduction.stop,
        reduction.actual_callbacks,
        output_path.display()
    );
    Ok(
        if matches!(
            reduction.stop,
            RepFaultReductionStop::CallbackBudgetExhausted
                | RepFaultReductionStop::CallbackError
                | RepFaultReductionStop::FlakyInitial
                | RepFaultReductionStop::FlakyCandidate
                | RepFaultReductionStop::FinalConfirmationFailed
        ) {
            ExitCode::from(EXIT_HARNESS_FAILURE)
        } else {
            ExitCode::SUCCESS
        },
    )
}

fn validate_rep_fault_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let parts = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42l-rep-fault"];
    if parts.len() <= allowed.len()
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || parts
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(part, expected)| *part != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(format!(
            "--output-dir must be a new child directory under {REP_FAULT_REDUCE_WORK_DIR}"
        ));
    }
    let mut prefix = workspace_root();
    for component in parts {
        prefix.push(component.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir contains a symlink: {}",
                    prefix.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("could not inspect output path: {error}")),
        }
    }
    Ok(())
}

fn run_rep_fault_interpreter(loaded: &v2::LoadedFixture) -> Result<v2::RunResult, String> {
    let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
        .map_err(|error| error.to_string())?;
    let result = execute_fixture_v2(loaded, &mut memory);
    result
        .validate_for(loaded)
        .map_err(|error| format!("invalid interpreter result: {error}"))?;
    Ok(result)
}

fn rep_fault_reduced_fixture_bytes(
    original: &v2::Fixture,
    reduced: &v2::Fixture,
    original_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    if reduced == original {
        Ok(original_bytes.to_vec())
    } else {
        reduced.to_json().map_err(|error| error.to_string())
    }
}

pub fn reduce_mov_memory(args: &[String]) -> ExitCode {
    match reduce_mov_memory_inner(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("MOV memory reducer: {error}");
            ExitCode::from(EXIT_INVALID_INPUT)
        }
    }
}

fn reduce_mov_memory_inner(args: &[String]) -> Result<ExitCode, String> {
    use od_testkit::v2;

    let mut input = None;
    let mut output = None;
    let mut budget = MOV_MEMORY_REDUCER_DEFAULT_BUDGET;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--limit" => {
                i += 1;
                budget = args
                    .get(i)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                i += 1;
                output = Some(args.get(i).ok_or("--output-dir requires a path")?.clone());
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown MOV memory reducer option: {value}"));
            }
            value if input.is_none() => input = Some(value.to_string()),
            value => return Err(format!("unexpected MOV memory reducer argument: {value}")),
        }
        i += 1;
    }
    let input = input
        .ok_or("usage: od-runner --reduce-mov-memory <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=MOV_MEMORY_REDUCER_MAX_BUDGET).contains(&budget) {
        return Err(format!(
            "--limit must be 4..={MOV_MEMORY_REDUCER_MAX_BUDGET}"
        ));
    }
    let relative = std::path::PathBuf::from(output.unwrap_or_else(|| {
        format!(
            "{MOV_MEMORY_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    }));
    validate_mov_memory_output_dir(&relative)?;
    let root = workspace_root().join(&relative);
    let original_bytes = read_file_bounded(&input, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|error| format!("invalid strict-schema fixture: {error}"))?;
    let expected =
        serde_json::to_vec_pretty(&mov_memory_oracle(&loaded.fixture, &loaded.input_sha256)?)
            .map_err(|error| error.to_string())?;
    fs::create_dir_all(root.parent().ok_or("output directory has no parent")?)
        .map_err(|error| error.to_string())?;
    fs::create_dir(&root)
        .map_err(|error| format!("could not create fresh output directory: {error}"))?;
    let root = fs::canonicalize(&root).map_err(|error| error.to_string())?;
    let callbacks = root.join("callbacks");
    let candidates = callbacks.join("candidates");
    fs::create_dir(&callbacks).map_err(|error| error.to_string())?;
    fs::create_dir(&candidates).map_err(|error| error.to_string())?;
    write_new(root.join("original.case.json"), &original_bytes)?;
    write_new(root.join("expected-original.json"), &expected)?;
    let mut sequence = 0usize;
    let mut repeats = HashMap::<String, usize>::new();
    let mut saved = HashSet::<String>::new();
    let reduction = reduce_mov_memory_fixture(
        &loaded.fixture,
        &loaded.input_sha256,
        budget,
        |candidate| {
            sequence += 1;
            let is_original = candidate == &loaded.fixture;
            let bytes = if is_original {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|e| e.to_string())?
            };
            let digest = sha256_hex(&bytes);
            let fixture_path = if is_original {
                std::path::PathBuf::from("original.case.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates").join(format!("{digest}.case.json"))
            };
            let expected_path = if is_original {
                std::path::PathBuf::from("expected-original.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates")
                    .join(format!("{digest}.expected.json"))
            };
            let expected_bytes = serde_json::to_vec_pretty(&mov_memory_oracle(candidate, &digest)?)
                .map_err(|error| error.to_string())?;
            if !is_original && saved.insert(digest.clone()) {
                write_new(root.join(&fixture_path), &bytes)?;
                write_new(root.join(&expected_path), &expected_bytes)?;
            }
            let repeat = repeats.entry(digest.clone()).or_default();
            *repeat += 1;
            let run = if is_original {
                run_mov_memory_interpreter(&loaded)
            } else {
                match v2::Fixture::from_json(&bytes) {
                    Ok(candidate_loaded) => run_mov_memory_interpreter(&candidate_loaded),
                    Err(error) => {
                        write_callback_record(
                            &callbacks,
                            sequence,
                            &serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_path,"repeat":*repeat,"backend":"interpreter","status":"invalid_candidate","error":error.to_string()}),
                        )?;
                        return Err(format!("candidate failed strict validation: {error}"));
                    }
                }
            };
            let result = match run {
                Ok(result) => result,
                Err(error) => {
                    write_callback_record(
                        &callbacks,
                        sequence,
                        &serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_path,"repeat":*repeat,"backend":"interpreter","status":"harness_error","error":error}),
                    )?;
                    return Err(error);
                }
            };
            let result_bytes = result.to_json().map_err(|e| e.to_string())?;
            let result_path = std::path::PathBuf::from("callbacks")
                .join(format!("run-{sequence:06}.result.json"));
            write_new(root.join(&result_path), &result_bytes)?;
            write_callback_record(
                &callbacks,
                sequence,
                &serde_json::json!({"sequence":sequence,"fixture_sha256":digest,"fixture":fixture_path,"repeat":*repeat,"backend":result.backend,"status":"completed","outcome":result.outcome,"expected_sha256":sha256_hex(&expected_bytes),"expected":expected_path,"result_sha256":sha256_hex(&result_bytes),"result":result_path}),
            )?;
            Ok(result)
        },
    )?;
    for (i, result) in reduction.initial_results.iter().enumerate() {
        write_new(
            root.join(format!("initial-{}.result.json", i + 1)),
            &result.to_json().map_err(|e| e.to_string())?,
        )?;
    }
    for (i, result) in reduction.final_results.iter().enumerate() {
        write_new(
            root.join(format!("final-{}.result.json", i + 1)),
            &result.to_json().map_err(|e| e.to_string())?,
        )?;
    }
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|fixture| {
            if fixture == &loaded.fixture {
                Ok(original_bytes.clone())
            } else {
                fixture.to_json().map_err(|e| e.to_string())
            }
        })
        .transpose()?;
    let mut expected_reduced_sha256 = None;
    if let Some(bytes) = &reduced_bytes {
        write_new(root.join("reduced.case.json"), bytes)?;
        let result = serde_json::to_vec_pretty(
            reduction
                .expected_reduced
                .as_ref()
                .ok_or("reduced fixture lacks oracle result")?,
        )
        .map_err(|e| e.to_string())?;
        expected_reduced_sha256 = Some(sha256_hex(&result));
        write_new(root.join("expected-reduced.json"), &result)?;
    }
    let runner = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let original_artifact = root.join("original.case.json");
    let replay_original = vec![
        runner.clone(),
        "--fixture".into(),
        original_artifact.display().to_string(),
        "--engine".into(),
        "interpreter".into(),
        "--json".into(),
    ];
    let reduced_artifact = root.join("reduced.case.json");
    let replay_reduced = reduced_bytes.as_ref().map(|_| {
        vec![
            runner.clone(),
            "--fixture".into(),
            reduced_artifact.display().to_string(),
            "--engine".into(),
            "interpreter".into(),
            "--json".into(),
        ]
    });
    let replay_cwd = std::env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let replay_nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let replay_reducer_output = relative.join(format!("replay-{replay_nonce}"));
    let reducer_argv = vec![
        runner.clone(),
        "--reduce-mov-memory".into(),
        original_artifact.display().to_string(),
        "--limit".into(),
        budget.to_string(),
        "--output-dir".into(),
        replay_reducer_output.display().to_string(),
    ];
    let quote_argv = |argv: &[String]| {
        argv.iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let report = serde_json::json!({
        "report_version":1,"reducer":MOV_MEMORY_REDUCER_VERSION,"oracle":"independent-qword-byte-store-v1",
        "profile":"s2-long-integer-v1","instruction_bytes":"488903","stop_reason":reduction.stop,
        "stop_detail":reduction.stop_detail,"source_fixture":input,"original_sha256":sha256_hex(&original_bytes),
        "reduced_sha256":reduced_bytes.as_ref().map(|bytes|sha256_hex(bytes)),
        "initial_fingerprint":reduction.initial_fingerprint,"final_fingerprint":reduction.final_fingerprint,
        "initial_hamming_weight":reduction.initial_hamming_weight,"final_hamming_weight":reduction.final_hamming_weight,
        "call_budget":budget,"actual_callbacks":reduction.actual_callbacks,"callback_records":sequence,
        "candidate_proposals":reduction.candidate_proposals,"candidate_runs":reduction.candidate_runs,
        "accepted_candidates":reduction.accepted_candidates,"candidate_fixtures_saved":saved.len(),
        "revision":local_revision(),"toolchain":local_rustc_version(),"provenance":loaded.fixture.provenance,
        "native":"not_run","physical_hardware":"not_run",
        "replay":{"working_directory":replay_cwd,"argv_original":replay_original,"command_original":quote_argv(&replay_original),
            "argv_reduced":replay_reduced,"command_reduced":replay_reduced.as_ref().map(|argv|quote_argv(argv)),
            "argv_reducer":reducer_argv,"command_reducer":quote_argv(&reducer_argv),
            "original_sha256":sha256_hex(&original_bytes),"reduced_sha256":reduced_bytes.as_ref().map(|bytes|sha256_hex(bytes))},
        "result_sha256":{"initial":reduction.initial_results.iter().map(|r|r.to_json().map(|b|sha256_hex(&b)).map_err(|e|e.to_string())).collect::<Result<Vec<_>,_>>()?,
            "final":reduction.final_results.iter().map(|r|r.to_json().map(|b|sha256_hex(&b)).map_err(|e|e.to_string())).collect::<Result<Vec<_>,_>>()?,
            "expected_original":sha256_hex(&expected),"expected_reduced":expected_reduced_sha256},
        "output_files":{"original_fixture":"original.case.json","expected_original":"expected-original.json","callback_evidence":"callbacks/","reduced_fixture":reduced_bytes.is_some()}
    });
    write_new(
        root.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )?;
    println!(
        "MOV memory reducer: {:?}; callbacks={}; output={}",
        reduction.stop,
        reduction.actual_callbacks,
        root.display()
    );
    if matches!(
        reduction.stop,
        MovMemoryReductionStop::FlakyInitial
            | MovMemoryReductionStop::FlakyCandidate
            | MovMemoryReductionStop::CallbackBudgetExhausted
            | MovMemoryReductionStop::CallbackError
            | MovMemoryReductionStop::FinalConfirmationFailed
    ) {
        Ok(ExitCode::from(EXIT_HARNESS_FAILURE))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn run_mov_memory_interpreter(
    loaded: &od_testkit::v2::LoadedFixture,
) -> Result<od_testkit::v2::RunResult, String> {
    let mut memory =
        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).map_err(|e| e.to_string())?;
    let result = execute_fixture_v2(loaded, &mut memory);
    result
        .validate_for(loaded)
        .map_err(|e| format!("invalid interpreter result: {e}"))?;
    Ok(result)
}

fn validate_mov_memory_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let components = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42n-mov-memory-reducer"];
    if components.len() <= allowed.len()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || components
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(part, expected)| *part != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(format!(
            "--output-dir must be a new child under {MOV_MEMORY_REDUCE_WORK_DIR}"
        ));
    }
    let mut cursor = workspace_root();
    for component in components {
        cursor.push(component.as_os_str());
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir contains symlink {}",
                    cursor.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("could not inspect output path: {error}")),
        }
    }
    Ok(())
}

pub fn reduce_push_pop(args: &[String]) -> ExitCode {
    match reduce_push_pop_inner(args) {
        Ok(code) => code,
        Err(error) => invalid_input(&error),
    }
}

fn reduce_push_pop_inner(args: &[String]) -> Result<ExitCode, String> {
    use od_testkit::v2;

    let mut input_path = None;
    let mut output_dir = None;
    let mut call_budget = STACK_REDUCER_DEFAULT_BUDGET;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--limit" => {
                index += 1;
                call_budget = args
                    .get(index)
                    .ok_or("--limit requires an integer")?
                    .parse()
                    .map_err(|_| "--limit must be an integer")?;
            }
            "--output-dir" => {
                index += 1;
                output_dir = Some(
                    args.get(index)
                        .ok_or("--output-dir requires a path")?
                        .clone(),
                );
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown stack reducer option: {value}"));
            }
            value if input_path.is_none() => input_path = Some(value.to_string()),
            value => return Err(format!("unexpected stack reducer argument: {value}")),
        }
        index += 1;
    }
    let input_path = input_path
        .ok_or("usage: od-runner --reduce-push-pop <fixture> [--limit N] [--output-dir DIR]")?;
    if !(4..=STACK_REDUCER_MAX_BUDGET).contains(&call_budget) {
        return Err(format!("--limit must be 4..={STACK_REDUCER_MAX_BUDGET}"));
    }
    let output_dir = output_dir.unwrap_or_else(|| {
        format!(
            "{STACK_REDUCE_WORK_DIR}/{}",
            std::path::Path::new(&input_path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        )
    });
    let output_relative = std::path::Path::new(&output_dir);
    validate_stack_output_dir(output_relative)?;
    let output_path = workspace_root().join(output_relative);

    let original_bytes =
        read_file_bounded(&input_path, v2::MAX_FIXTURE_JSON_BYTES, "fixture JSON")?;
    let loaded = v2::Fixture::from_json(&original_bytes)
        .map_err(|error| format!("invalid strict-schema fixture: {error}"))?;
    stack_oracle(&loaded.fixture, &loaded.input_sha256)?;
    fs::create_dir_all(
        output_path
            .parent()
            .ok_or("output directory has no parent")?,
    )
    .map_err(|error| format!("could not create output parent: {error}"))?;
    fs::create_dir(&output_path)
        .map_err(|error| format!("could not create fresh output directory: {error}"))?;
    let output_path = fs::canonicalize(&output_path)
        .map_err(|error| format!("could not canonicalize output directory: {error}"))?;
    let callback_dir = output_path.join("callbacks");
    let candidate_dir = callback_dir.join("candidates");
    fs::create_dir(&callback_dir)
        .map_err(|error| format!("could not create callback evidence directory: {error}"))?;
    fs::create_dir(&candidate_dir)
        .map_err(|error| format!("could not create candidate evidence directory: {error}"))?;
    write_new(output_path.join("original.case.json"), &original_bytes)?;

    let mut callback_sequence = 0usize;
    let mut callback_repeats = HashMap::<String, usize>::new();
    let mut saved_candidate_digests = HashSet::<String>::new();
    let reduction = reduce_stack_fixture_with_input_digest(
        &loaded.fixture,
        &loaded.input_sha256,
        call_budget,
        |candidate| {
            callback_sequence += 1;
            let original_candidate = candidate == &loaded.fixture;
            let candidate_bytes = if original_candidate {
                original_bytes.clone()
            } else {
                candidate.to_json().map_err(|error| error.to_string())?
            };
            let candidate_sha256 = sha256_hex(&candidate_bytes);
            let candidate_relative = if original_candidate {
                std::path::PathBuf::from("original.case.json")
            } else {
                std::path::PathBuf::from("callbacks/candidates")
                    .join(format!("{candidate_sha256}.case.json"))
            };
            if !original_candidate && saved_candidate_digests.insert(candidate_sha256.clone()) {
                write_new(output_path.join(&candidate_relative), &candidate_bytes)?;
            }
            let repeat = callback_repeats
                .entry(candidate_sha256.clone())
                .or_default();
            *repeat += 1;
            let result = if original_candidate {
                run_push_pop_interpreter(&loaded)
            } else {
                let candidate_loaded = match v2::Fixture::from_json(&candidate_bytes) {
                    Ok(value) => value,
                    Err(error) => {
                        let record = serde_json::json!({
                            "sequence": callback_sequence,
                            "fixture_sha256": candidate_sha256,
                            "fixture": candidate_relative,
                            "repeat": *repeat,
                            "backend": "interpreter",
                            "status": "invalid_candidate",
                            "error": error.to_string()
                        });
                        write_callback_record(&callback_dir, callback_sequence, &record)?;
                        return Err(format!("candidate failed strict validation: {error}"));
                    }
                };
                run_push_pop_interpreter(&candidate_loaded)
            };
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    let record = serde_json::json!({
                        "sequence": callback_sequence,
                        "fixture_sha256": candidate_sha256,
                        "fixture": candidate_relative,
                        "repeat": *repeat,
                        "backend": "interpreter",
                        "status": "harness_error",
                        "error": error
                    });
                    write_callback_record(&callback_dir, callback_sequence, &record)?;
                    return Err(error);
                }
            };
            let result_bytes = result.to_json().map_err(|error| error.to_string())?;
            let result_relative = std::path::PathBuf::from("callbacks")
                .join(format!("run-{callback_sequence:06}.result.json"));
            write_new(output_path.join(&result_relative), &result_bytes)?;
            let record = serde_json::json!({
                "sequence": callback_sequence,
                "fixture_sha256": candidate_sha256,
                "fixture": candidate_relative,
                "repeat": *repeat,
                "backend": result.backend,
                "status": "completed",
                "outcome": result.outcome,
                "result_sha256": sha256_hex(&result_bytes),
                "result": result_relative
            });
            write_callback_record(&callback_dir, callback_sequence, &record)?;
            Ok(result)
        },
    )?;

    let mut initial_result_sha256 = Vec::with_capacity(reduction.initial_results.len());
    for (index, result) in reduction.initial_results.iter().enumerate() {
        let bytes = result.to_json().map_err(|error| error.to_string())?;
        initial_result_sha256.push(sha256_hex(&bytes));
        write_new(
            output_path.join(format!("initial-{}.result.json", index + 1)),
            &bytes,
        )?;
    }
    let mut final_result_sha256 = Vec::with_capacity(reduction.final_results.len());
    for (index, result) in reduction.final_results.iter().enumerate() {
        let bytes = result.to_json().map_err(|error| error.to_string())?;
        final_result_sha256.push(sha256_hex(&bytes));
        write_new(
            output_path.join(format!("final-{}.result.json", index + 1)),
            &bytes,
        )?;
    }
    let expected_original_bytes = serde_json::to_vec_pretty(&reduction.expected_original)
        .map_err(|error| error.to_string())?;
    let expected_original_sha256 = sha256_hex(&expected_original_bytes);
    write_new(
        output_path.join("expected-original.json"),
        &expected_original_bytes,
    )?;
    let reduced_bytes = reduction
        .reduced_fixture
        .as_ref()
        .map(|fixture| fixture.to_json().map_err(|error| error.to_string()))
        .transpose()?;
    let mut expected_reduced_sha256 = None;
    if let Some(bytes) = &reduced_bytes {
        write_new(output_path.join("reduced.case.json"), bytes)?;
        let expected = reduction
            .expected_reduced
            .as_ref()
            .ok_or("reduced fixture has no final independent oracle result")?;
        let expected_bytes =
            serde_json::to_vec_pretty(expected).map_err(|error| error.to_string())?;
        expected_reduced_sha256 = Some(sha256_hex(&expected_bytes));
        write_new(output_path.join("expected-reduced.json"), &expected_bytes)?;
    }
    let runner_executable = std::env::current_exe()
        .map_err(|error| format!("could not locate current runner executable: {error}"))?
        .canonicalize()
        .map_err(|error| format!("could not canonicalize runner executable: {error}"))?
        .display()
        .to_string();
    let original_artifact = output_path.join("original.case.json");
    let replay_original = format!(
        "{} --fixture {} --engine interpreter --json",
        shell_quote(&runner_executable),
        shell_quote(&original_artifact.display().to_string())
    );
    let reduced_artifact = output_path.join("reduced.case.json");
    let replay_reduced = reduced_bytes.as_ref().map(|_| {
        format!(
            "{} --fixture {} --engine interpreter --json",
            shell_quote(&runner_executable),
            shell_quote(&reduced_artifact.display().to_string())
        )
    });
    let argv_original = vec![
        runner_executable.clone(),
        "--fixture".to_string(),
        original_artifact.display().to_string(),
        "--engine".to_string(),
        "interpreter".to_string(),
        "--json".to_string(),
    ];
    let argv_reduced = reduced_bytes.as_ref().map(|_| {
        vec![
            runner_executable.clone(),
            "--fixture".to_string(),
            reduced_artifact.display().to_string(),
            "--engine".to_string(),
            "interpreter".to_string(),
            "--json".to_string(),
        ]
    });
    let argv_reducer = vec![
        runner_executable,
        "--reduce-push-pop".to_string(),
        input_path.clone(),
        "--limit".to_string(),
        call_budget.to_string(),
        "--output-dir".to_string(),
        output_relative.display().to_string(),
    ];
    let command_reducer = argv_reducer
        .iter()
        .map(|argument| shell_quote(argument))
        .collect::<Vec<_>>()
        .join(" ");
    let replay_working_directory = std::env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|error| format!("could not canonicalize replay working directory: {error}"))?;
    let report = serde_json::json!({
        "report_version": 1,
        "reducer": "od-testkit-s2-42g-qword-push-pop-v1",
        "profile": "s2-long-integer-v1",
        "operation": reduction.operation,
        "stop_reason": reduction.stop,
        "stop_detail": reduction.stop_detail,
        "source_fixture": input_path,
        "original_sha256": sha256_hex(&original_bytes),
        "reduced_sha256": reduced_bytes.as_ref().map(|bytes| sha256_hex(bytes)),
        "result_sha256": {
            "initial": initial_result_sha256,
            "final": final_result_sha256,
            "expected_original": expected_original_sha256,
            "expected_reduced": expected_reduced_sha256
        },
        "initial_fingerprint": reduction.initial_fingerprint,
        "final_fingerprint": reduction.final_fingerprint,
        "call_budget": call_budget,
        "actual_callbacks": reduction.actual_callbacks,
        "callback_records": callback_sequence,
        "candidate_fixtures_saved": saved_candidate_digests.len(),
        "candidate_proposals": reduction.candidate_proposals,
        "candidate_runs": reduction.candidate_runs,
        "accepted_candidates": reduction.accepted_candidates,
        "initial_hamming_weight": reduction.initial_hamming_weight,
        "final_hamming_weight": reduction.final_hamming_weight,
        "revision": local_revision(),
        "toolchain": local_rustc_version(),
        "provenance": loaded.fixture.provenance,
        "replay": {
            "working_directory": replay_working_directory,
            "argv_original": argv_original,
            "command_original": replay_original,
            "argv_reduced": argv_reduced,
            "command_reduced": replay_reduced,
            "argv_reducer": argv_reducer,
            "command_reducer": command_reducer
        },
        "native": "not_run",
        "physical_hardware": "not_run",
        "synthetic_callbacks": "unit tests only; no CPU mismatch or native evidence",
        "output_files": {
            "original_fixture": "original.case.json",
            "initial_results": reduction.initial_results.len(),
            "final_results": reduction.final_results.len(),
            "callback_evidence": "callbacks/",
            "expected_original": true,
            "reduced_fixture": reduced_bytes.is_some(),
            "expected_reduced": expected_reduced_sha256.is_some()
        }
    });
    write_new(
        output_path.join("report.json"),
        &serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )?;
    println!(
        "stack reducer: {:?}; callbacks={}; output={}",
        reduction.stop,
        reduction.actual_callbacks,
        output_path.display()
    );
    if matches!(
        reduction.stop,
        StackReductionStop::FlakyInitial
            | StackReductionStop::FlakyCandidate
            | StackReductionStop::CandidateBudgetExhausted
            | StackReductionStop::CallbackError
            | StackReductionStop::FinalConfirmationFailed
    ) {
        Ok(ExitCode::from(EXIT_HARNESS_FAILURE))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn run_push_pop_interpreter(
    loaded: &od_testkit::v2::LoadedFixture,
) -> Result<od_testkit::v2::RunResult, String> {
    let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
        .map_err(|error| error.to_string())?;
    let result = execute_fixture_v2(loaded, &mut memory);
    result
        .validate_for(loaded)
        .map_err(|error| format!("invalid interpreter result: {error}"))?;
    Ok(result)
}

fn read_file_bounded(path: &str, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|error| format!("could not open {label}: {error}"))?;
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read {label}: {error}"))?;
    if bytes.len() > max_bytes {
        return Err(format!("{label} exceeds the {max_bytes}-byte limit"));
    }
    Ok(bytes)
}

fn write_callback_record(
    directory: &std::path::Path,
    sequence: usize,
    record: &serde_json::Value,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| error.to_string())?;
    write_new(
        directory.join(format!("run-{sequence:06}.record.json")),
        &bytes,
    )
}

fn validate_stack_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let parts = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42g-stack"];
    if parts.len() <= allowed.len()
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || parts
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(part, expected)| *part != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(format!(
            "--output-dir must be a new child directory under {STACK_REDUCE_WORK_DIR}"
        ));
    }
    let mut prefix = workspace_root();
    for component in parts {
        prefix.push(component.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir contains a symlink: {}",
                    prefix.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("could not inspect output path: {error}")),
        }
    }
    Ok(())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn validate_native_xorpd_output_dir(path: &std::path::Path) -> Result<(), String> {
    use std::path::Component;
    let parts = path.components().collect::<Vec<_>>();
    let allowed = ["work", "stage2", "s2-42b-xorpd"];
    if parts.len() <= allowed.len()
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || parts
            .iter()
            .take(allowed.len())
            .zip(allowed)
            .any(|(part, expected)| *part != Component::Normal(std::ffi::OsStr::new(expected)))
    {
        return Err(format!(
            "--output-dir must be a new child directory under {NATIVE_XORPD_REDUCE_WORK_DIR}"
        ));
    }
    let mut prefix = workspace_root();
    for component in parts {
        prefix.push(component.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(format!(
                    "--output-dir path contains a symlink: {}",
                    prefix.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(format!("could not inspect output path: {error}")),
        }
    }
    Ok(())
}

fn workspace_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn write_new(path: std::path::PathBuf, bytes: &[u8]) -> Result<(), String> {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| format!("could not create {}: {error}", path.display()))?;
    output
        .write_all(bytes)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

fn expected_native_xorpd_oracle(
    loaded: &od_testkit::v2::LoadedFixture,
    reference: &od_testkit::v2::RunResult,
) -> Result<od_testkit::v2::RunResult, String> {
    use od_testkit::result::MemoryRegionSnapshot;
    use od_testkit::v2::{Outcome, Snapshot};
    let fixture = &loaded.fixture;
    let sse = fixture
        .initial_state
        .sse
        .as_ref()
        .ok_or("missing SSE state")?;
    let mut state = fixture.initial_state.clone();
    let mut xmm0 = decode_hex_bytes(&sse.xmm[0])?;
    let xmm1 = decode_hex_bytes(&sse.xmm[1])?;
    if xmm0.len() != 16 || xmm1.len() != 16 {
        return Err("invalid XORPD operand width".into());
    }
    for (left, right) in xmm0.iter_mut().zip(xmm1) {
        *left ^= right;
    }
    state.sse.as_mut().ok_or("missing SSE state")?.xmm[0] = encode_hex_bytes(&xmm0);
    state.rip = fixture.stop_rip.ok_or("missing stop RIP")?;
    Ok(od_testkit::v2::RunResult {
        schema_version: od_testkit::v2::SCHEMA_VERSION,
        case_id: fixture.case_id.clone(),
        input_sha256: loaded.input_sha256.clone(),
        profile: fixture.profile,
        backend: reference.backend,
        outcome: Outcome::StopAddress {},
        instructions_executed: Observation::Available { value: HexU64(1) },
        snapshot: Observation::Available {
            value: Snapshot {
                state,
                rflags_defined: fixture.rflags_mask,
                memory: fixture
                    .memory
                    .iter()
                    .map(|region| MemoryRegionSnapshot {
                        region_id: region.region_id.clone(),
                        guest_address: region.guest_address,
                        bytes_hex: region.initial_bytes_hex.clone(),
                    })
                    .collect(),
                xorpd_prerequisites: None,
                minss_invalid_controls: None,
                maxss_unmasked_controls: None,
                minsd_unmasked_controls: None,
                maxsd_unmasked_controls: None,
                minpd_unmasked_controls: None,
                minps_memory_rax_controls: None,
                sqrtps_memory_rax_controls: None,
                sqrtps_memory_rax_unmasked_controls: None,
                rcpps_memory_rax_controls: None,
                rcpss_memory_rax_controls: None,
                rsqrtps_memory_rax_controls: None,
                rsqrtss_memory_rax_controls: None,
                addps_memory_rax_controls: None,
                addps_memory_rax_unmasked_controls: None,
                subps_memory_rax_unmasked_controls: None,
                mulps_memory_rax_unmasked_controls: None,
                sqrtss_memory_rax_controls: None,
                sqrtss_memory_rax_unmasked_controls: None,
                sqrtpd_memory_rax_controls: None,
                sqrtpd_memory_rax_unmasked_controls: None,
                sqrtsd_memory_rax_controls: None,
                sqrtsd_memory_rax_unmasked_controls: None,
                minps_unmasked_controls: None,
                maxps_unmasked_controls: None,
                maxpd_unmasked_controls: None,
                cvtdq2pd_controls: None,
                cvtdq2pd_memory_controls: None,
                cvtdq2ps_controls: None,
                cvtdq2ps_memory_controls: None,
                cvtdq2ps_m128_unmasked_controls: None,
                cvtps2dq_controls: None,
                cvttps2dq_controls: None,
                cvttps2dq_m128_controls: None,
                cvttps2dq_m128_unmasked_controls: None,
                cvtps2dq_m128_controls: None,
                cvtps2dq_m128_unmasked_controls: None,
                cvtpd2dq_controls: None,
                cvttpd2dq_controls: None,
                cvttpd2dq_m128_controls: None,
                cvtpd2dq_m128_controls: None,
                cvtpd2dq_m128_unmasked_controls: None,
                cvttpd2dq_m128_unmasked_controls: None,
                sqrtss_controls: None,
                sqrtsd_controls: None,
                sqrtps_controls: None,
                sqrtpd_controls: None,
                subpd_controls: None,
                subpd_memory_rax_unmasked_controls: None,
                mulpd_controls: None,
                mulpd_memory_rax_unmasked_controls: None,
                addpd_controls: None,
                addpd_memory_rax_unmasked_controls: None,
                cvtpd2ps_controls: None,
                addsd_controls: None,
                addss_controls: None,
                addps_controls: None,
                divpd_controls: None,
                divpd_memory_rax_unmasked_controls: None,
                divsd_controls: None,
                divps_controls: None,
                divps_memory_rax_unmasked_controls: None,
                divss_controls: None,
                divss_memory_rax_unmasked_controls: None,
                mulsd_controls: None,
                mulss_controls: None,
                mulss_memory_rax_unmasked_controls: None,
                mulps_controls: None,
                subps_controls: None,
                subsd_controls: None,
                subsd_memory_rax_unmasked_controls: None,
                mulsd_memory_rax_unmasked_controls: None,
                divsd_memory_rax_unmasked_controls: None,
                subss_controls: None,
                cvtss2sd_controls: None,
                cvtsd2ss_controls: None,
                cvtpi2pd_memory_controls: None,
                cvtpi2pd_register_controls: None,
                cvtpi2ps_memory_controls: None,
                cvtpi2ps_register_controls: None,
                cvttps2pi_memory_controls: None,
                cvtps2pi_memory_controls: None,
                cvtps2pi_register_controls: None,
                cvtpd2pi_register_controls: None,
                cvttpd2pi_register_controls: None,
                cvttpd2pi_memory_controls: None,
                cvtpd2pi_memory_controls: None,
                cvtps2pd_controls: None,
                cvtps2pd_m64_controls: None,
                cvtss2sd_m32_controls: None,
                cvtsd2ss_m64_controls: None,
                cvtpd2ps_m128_controls: None,
                comiss_ucomiss_controls: None,
                cmpss_controls: None,
                cmpsd_controls: None,
                cmppd_controls: None,
                cmpps_controls: None,
                comisd_ucomisd_controls: None,
                comisd_memory_rax_controls: None,
                comisd_memory_rax_invalid_controls: None,
                ucomisd_memory_rax_controls: None,
                ucomisd_memory_rax_invalid_controls: None,
                comiss_memory_rax_controls: None,
                comiss_memory_invalid_rax_controls: None,
                ucomiss_memory_rax_controls: None,
                ucomiss_memory_invalid_rax_controls: None,
                cmpss_memory_rax_controls: None,
                cmpsd_memory_rax_controls: None,
                cmppd_memory_rax_controls: None,
                cmpps_memory_rax_controls: None,
                minsd_memory_rax_controls: None,
                maxss_memory_rax_controls: None,
                minss_memory_rax_controls: None,
                minss_memory_unmasked_rax_controls: None,
                maxss_memory_unmasked_rax_controls: None,
                addss_memory_rax_controls: None,
                addss_memory_rax_unmasked_controls: None,
                subss_memory_rax_unmasked_controls: None,
                addsd_memory_rax_controls: None,
                addsd_memory_rax_unmasked_controls: None,
                maxsd_memory_rax_controls: None,
                minpd_memory_rax_controls: None,
                maxpd_memory_rax_controls: None,
                maxps_memory_rax_controls: None,
                cvtsi2sd_r32_controls: None,
                cvtsi2sd_r32_memory_controls: None,
                cvtsi2ss_r32_memory_controls: None,
                cvtsi2ss_r64_memory_controls: None,
                cvtsi2sd_r64_controls: None,
                cvtsi2sd_r64_memory_controls: None,
                cvtsi2ss_controls: None,
                cvtss2si_controls: None,
                cvtsd2si_controls: None,
                cvtsd2si_r32_memory_controls: None,
                cvtsd2si_r32_memory_unmasked_controls: None,
                cvttss2si_r32_memory_unmasked_controls: None,
                cvtsd2si_r64_memory_controls: None,
                cvttsd2si_r32_memory_controls: None,
                cvttsd2si_r32_memory_unmasked_controls: None,
                cvttsd2si_r64_memory_controls: None,
                cvtss2si_r32_memory_controls: None,
                cvtss2si_r32_memory_unmasked_controls: None,
                cvtss2si_r64_memory_controls: None,
                cvttss2si_r32_memory_controls: None,
                cvttss2si_r64_memory_controls: None,
                fxsave64_cr0_controls: None,
                fxrstor64_cr0_controls: None,
                rdtsc_source_calls: None,
                exception: Observation::Available { value: None },
            },
        },
        build: reference.build.clone(),
        machine: reference.machine.clone(),
    })
}

fn validate_native_xorpd_result(
    loaded: &od_testkit::v2::LoadedFixture,
    result: &od_testkit::v2::RunResult,
) -> Result<(), String> {
    use od_testkit::v2::Outcome;

    let case_id = &loaded.fixture.case_id;
    if result.profile != od_testkit::v2::Profile::LongNativeXorpdXmm0Xmm1V1
        || result.backend != Backend::Interpreter
        || !matches!(result.outcome, Outcome::StopAddress {})
        || result.instructions_executed != (Observation::Available { value: HexU64(1) })
    {
        return Err(format!(
            "mandatory interpreter execution did not complete for {case_id}"
        ));
    }
    let Observation::Available { value: snapshot } = &result.snapshot else {
        return Err(format!("interpreter result is missing for {case_id}"));
    };
    let initial_sse = loaded
        .fixture
        .initial_state
        .sse
        .as_ref()
        .ok_or_else(|| format!("missing SSE input for {case_id}"))?;
    let mut expected_state = loaded.fixture.initial_state.clone();
    let mut expected_xmm0 = decode_hex_bytes(&initial_sse.xmm[0])?;
    let xmm1 = decode_hex_bytes(&initial_sse.xmm[1])?;
    if expected_xmm0.len() != 16 || xmm1.len() != 16 {
        return Err(format!("XMM operand length is invalid for {case_id}"));
    }
    for (destination, source) in expected_xmm0.iter_mut().zip(xmm1) {
        *destination ^= source;
    }
    expected_state
        .sse
        .as_mut()
        .expect("strict native XORPD schema requires SSE state")
        .xmm[0] = encode_hex_bytes(&expected_xmm0);
    expected_state.rip = loaded.fixture.stop_rip.expect("strict fixture stop RIP");
    if snapshot.state != expected_state || snapshot.rflags_defined != loaded.fixture.rflags_mask {
        return Err(format!(
            "full state differs from independent XOR oracle for {case_id}"
        ));
    }
    if snapshot.memory.len() != 1
        || snapshot.memory[0].region_id != "code"
        || snapshot.memory[0].guest_address != loaded.fixture.memory[0].guest_address
        || snapshot.memory[0].bytes_hex != loaded.fixture.memory[0].initial_bytes_hex
    {
        return Err(format!("code mapping changed or is absent for {case_id}"));
    }
    if !matches!(snapshot.exception, Observation::Available { value: None }) {
        return Err(format!("unexpected exception observation for {case_id}"));
    }
    Ok(())
}

fn validate_native_xorpd_file_count(actual: usize, expected: usize) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("expected {expected} case files, found {actual}"))
    }
}

fn validate_native_xorpd_case_digest(
    bytes: &[u8],
    expected_digest: &str,
    case_id: &str,
) -> Result<(), String> {
    if sha256_hex(bytes) == expected_digest {
        Ok(())
    } else {
        Err(format!("case digest mismatch for {case_id}"))
    }
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn local_revision() -> String {
    if let Some(revision) = option_env!("OPEN_DESKTOP_GIT_REVISION") {
        return revision.to_string();
    }
    let Some(revision) = command_output("git", &["rev-parse", "HEAD"]) else {
        return "unavailable".into();
    };
    let dirty = command_output("git", &["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|status| !status.is_empty());
    if dirty {
        format!("{revision}+dirty")
    } else {
        revision
    }
}

fn local_revision_at(repository_root: &std::path::Path) -> String {
    if let Some(revision) = option_env!("OPEN_DESKTOP_GIT_REVISION") {
        return revision.to_string();
    }
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repository_root)
        .output()
        .ok()
        .filter(|output| output.status.success());
    let Some(revision) = output
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return "unavailable".into();
    };
    let dirty = std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(repository_root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .is_some_and(|status| !status.is_empty());
    if dirty {
        format!("{revision}+dirty")
    } else {
        revision
    }
}

fn local_rustc_version() -> String {
    option_env!("RUSTC_VERSION")
        .map(ToString::to_string)
        .or_else(|| command_output("rustc", &["--version"]))
        .unwrap_or_else(|| "rustc version unavailable".into())
}

fn run_native_xorpd_interpreter(
    loaded: &od_testkit::v2::LoadedFixture,
) -> Result<od_testkit::v2::RunResult, String> {
    let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
        .map_err(|error| error.to_string())?;
    let result = execute_fixture_v2(loaded, &mut memory);
    result
        .validate_for(loaded)
        .map_err(|error| format!("invalid interpreter result: {error}"))?;
    Ok(result)
}

fn decode_hex_bytes(value: &str) -> Result<Vec<u8>, String> {
    if value.len() % 2 != 0 {
        return Err("invalid odd-length XMM byte string".into());
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).map_err(|error| error.to_string())?;
            u8::from_str_radix(pair, 16).map_err(|error| error.to_string())
        })
        .collect()
}

fn encode_hex_bytes(bytes: &[u8]) -> String {
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(value, "{byte:02x}").expect("writing to String cannot fail");
    }
    value
}

pub fn convert_fixture_v1(args: &[String]) -> ExitCode {
    if args.len() != 2 {
        return invalid_input("usage: od-runner --convert-fixture-v1 CASE_V1.json CASE_V2.json");
    }
    let conversion = (|| -> Result<(), String> {
        let bytes = fs::read(&args[0]).map_err(|e| e.to_string())?;
        let input = Fixture::from_json(&bytes).map_err(|e| e.to_string())?;
        let output = od_testkit::v2::Fixture::convert_v1(&input).map_err(|e| e.to_string())?;
        let bytes = output.to_json().map_err(|e| e.to_string())?;
        // Explicit output and create_new preserve both historical and user files.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&args[1])
            .map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())?;
        println!(
            "converted_fixture_sha256={}",
            od_testkit::sha256_hex(&bytes)
        );
        Ok(())
    })();
    match conversion {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => invalid_input(&error),
    }
}

pub fn generate_corpus(args: &[String]) -> ExitCode {
    if args.len() != 3 {
        return invalid_input("usage: od-runner --generate-corpus SEED COUNT OUTPUT_DIR");
    }
    let seed = match parse_u64(&args[0]) {
        Ok(value) => value,
        Err(error) => return invalid_input(&error),
    };
    let count = match args[1].parse::<u32>() {
        Ok(value) if (1..=100_000).contains(&value) => value,
        _ => return invalid_input("COUNT must be an integer from 1 to 100000"),
    };
    let directory = std::path::Path::new(&args[2]);
    if let Err(error) = fs::create_dir(directory) {
        return invalid_input(&format!("could not create output directory: {error}"));
    }
    let mut corpus = Vec::new();
    for sequence in 0..count {
        let fixture = generate_fixture(seed, sequence);
        let bytes = match fixture.to_json() {
            Ok(bytes) => bytes,
            Err(error) => return invalid_input(&format!("generated fixture is invalid: {error}")),
        };
        corpus.extend_from_slice(&bytes);
        let path = directory.join(format!("{}.case.json", fixture.case_id));
        if let Err(error) = fs::write(path, bytes) {
            return invalid_input(&format!("could not write generated fixture: {error}"));
        }
    }
    println!(
        "generated {count} fixtures with seed 0x{seed:016x}; corpus_sha256={}",
        od_testkit::sha256_hex(&corpus)
    );
    ExitCode::SUCCESS
}

pub fn minimize_fixture(args: &[String]) -> ExitCode {
    let Some(input_path) = args.first() else {
        return invalid_input(
            "usage: od-runner --minimize CASE.json --output REDUCED.json [--max-attempts N]",
        );
    };
    let mut output_path = None;
    let mut max_attempts = 1_000usize;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--output" => {
                index += 1;
                output_path = args.get(index).map(String::as_str);
                if output_path.is_none() {
                    return invalid_input("missing value for --output");
                }
            }
            "--max-attempts" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return invalid_input("missing value for --max-attempts");
                };
                max_attempts = match value.parse::<usize>() {
                    Ok(value) if (2..=100_000).contains(&value) => value,
                    _ => return invalid_input("--max-attempts must be between 2 and 100000"),
                };
            }
            option => return invalid_input(&format!("unexpected minimizer argument '{option}'")),
        }
        index += 1;
    }
    let Some(output_path) = output_path else {
        return invalid_input("--minimize requires --output REDUCED.json");
    };
    let input = match fs::read(input_path) {
        Ok(input) => input,
        Err(error) => return invalid_input(&format!("could not read fixture: {error}")),
    };
    let loaded = match Fixture::from_json(&input) {
        Ok(loaded) => loaded,
        Err(error) => return invalid_input(&format!("invalid fixture: {error}")),
    };
    let result = minimize_fixture_value(&loaded.fixture, max_attempts, local_mismatch_class);
    let result = match result {
        Ok(result) => result,
        Err(MinimizeError::NoInitialMismatch) => {
            eprintln!("no stable interpreter/JIT mismatch exists for this fixture");
            return ExitCode::from(EXIT_MISMATCH);
        }
        Err(MinimizeError::FlakyInitialResult { .. }) => {
            eprintln!("initial mismatch was not stable across two executions");
            return ExitCode::from(EXIT_HARNESS_FAILURE);
        }
        Err(error) => return invalid_input(&format!("cannot minimize fixture: {error:?}")),
    };
    let bytes = match result.fixture.to_json() {
        Ok(bytes) => bytes,
        Err(error) => return invalid_input(&format!("minimized fixture is invalid: {error}")),
    };
    if let Err(error) = fs::write(output_path, bytes) {
        return invalid_input(&format!("could not write minimized fixture: {error}"));
    }
    println!(
        "minimized {}: {} -> {} instructions in {} attempts; mismatch={}",
        result.fixture.case_id,
        result.original_instruction_count,
        result.minimized_instruction_count,
        result.attempts,
        result.mismatch_class
    );
    ExitCode::SUCCESS
}

fn local_mismatch_class(fixture: &Fixture) -> Option<String> {
    let bytes = fixture.to_json().ok()?;
    let loaded = Fixture::from_json(&bytes).ok()?;
    let interpreter = execute_fixture(&loaded, Backend::Interpreter).ok()?;
    let jit = execute_fixture(&loaded, Backend::Jit).ok()?;
    let report = compare_result_values(&loaded, &interpreter, &jit).ok()?;
    report
        .differences
        .first()
        .map(|difference| difference.field.clone())
}

fn parse_u64(input: &str) -> Result<u64, String> {
    if let Some(hex) = input.strip_prefix("0x") {
        u64::from_str_radix(hex, 16)
            .map_err(|_| "SEED must be a decimal or 0x-prefixed u64".to_string())
    } else {
        input
            .parse()
            .map_err(|_| "SEED must be a decimal or 0x-prefixed u64".to_string())
    }
}

pub fn run_fixture(args: &[String]) -> ExitCode {
    let mut fixture_path = None;
    let mut engine = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "--engine" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return invalid_input("missing value for --engine");
                };
                engine = Some(value.as_str());
            }
            value if fixture_path.is_none() => fixture_path = Some(value),
            value => return invalid_input(&format!("unexpected fixture argument '{value}'")),
        }
        index += 1;
    }
    if !json {
        return invalid_input("--fixture requires --json");
    }
    let Some(fixture_path) = fixture_path else {
        return invalid_input(
            "usage: od-runner --fixture CASE.json --engine interpreter|jit|native|jit-block|jit-dispatch --json",
        );
    };
    let backend = match engine {
        Some("interpreter") => Backend::Interpreter,
        Some("jit") => Backend::Jit,
        Some("native") => Backend::NativeX86,
        Some("jit-block") => Backend::JitIrBlock,
        Some("jit-dispatch") => Backend::JitIrDispatch,
        Some(other) => return invalid_input(&format!("unknown fixture engine '{other}'")),
        None => {
            return invalid_input(
                "--fixture requires --engine interpreter|jit|native|jit-block|jit-dispatch",
            );
        }
    };

    let input = match fs::read(fixture_path) {
        Ok(input) => input,
        Err(error) => return invalid_input(&format!("could not read fixture: {error}")),
    };
    match fixture_schema_version(&input) {
        Ok(2) => return run_fixture_v2(&input, backend),
        Ok(1) => {}
        Ok(version) => return invalid_input(&format!("unsupported fixture schema {version}")),
        Err(error) => return invalid_input(&error),
    }
    let loaded = match Fixture::from_json(&input) {
        Ok(loaded) => loaded,
        Err(error) => return invalid_input(&format!("invalid fixture: {error}")),
    };
    let result = match execute_fixture(&loaded, backend) {
        Ok(result) => result,
        Err(ExecutionFailure::Unsupported(reason)) => {
            return emit_result(
                unsupported_result(&loaded, backend, reason),
                EXIT_UNSUPPORTED,
            );
        }
        Err(ExecutionFailure::InvalidInput(reason)) => {
            return emit_result(
                invalid_fixture_result(&loaded, backend, reason),
                EXIT_INVALID_INPUT,
            );
        }
        Err(ExecutionFailure::Harness(reason)) => {
            eprintln!("harness failure: {reason}");
            return ExitCode::from(EXIT_HARNESS_FAILURE);
        }
    };
    emit_result(result, 0)
}

fn fixture_schema_version(bytes: &[u8]) -> Result<u64, String> {
    if bytes.len() > od_testkit::v2::MAX_FIXTURE_JSON_BYTES {
        return Err("fixture JSON exceeds the v2 size limit".into());
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "fixture requires an unsigned integer schema_version".into())
}

fn run_fixture_v2(bytes: &[u8], backend: Backend) -> ExitCode {
    use od_testkit::v2;
    let loaded = match v2::Fixture::from_json(bytes) {
        Ok(value) => value,
        Err(error) => return invalid_input(&format!("invalid v2 fixture: {error}")),
    };
    let result = if backend == Backend::Interpreter {
        let mut memory = match od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture) {
            Ok(value) => value,
            Err(error) => return invalid_input(&error.to_string()),
        };
        execute_fixture_v2(&loaded, &mut memory)
    } else {
        v2::RunResult {
            schema_version: v2::SCHEMA_VERSION,
            case_id: loaded.fixture.case_id.clone(),
            input_sha256: loaded.input_sha256.clone(),
            profile: loaded.fixture.profile,
            backend,
            outcome: v2::Outcome::Unsupported {
                reason: "schema v2 execution is implemented only for the interpreter".into(),
            },
            instructions_executed: unavailable("engine was not executed"),
            snapshot: unavailable("engine was not executed"),
            build: build_metadata(),
            machine: machine_metadata(),
        }
    };
    let exit = match result.outcome {
        v2::Outcome::Unsupported { .. } => EXIT_UNSUPPORTED,
        v2::Outcome::TimedOut { .. }
        | v2::Outcome::Signaled { .. }
        | v2::Outcome::HarnessError { .. } => EXIT_HARNESS_FAILURE,
        _ => 0,
    };
    match result.to_json() {
        Ok(json) => match write_json(&json) {
            Ok(()) => ExitCode::from(exit),
            Err(error) => {
                eprintln!("harness failure: could not write v2 result: {error}");
                ExitCode::from(EXIT_HARNESS_FAILURE)
            }
        },
        Err(error) => {
            eprintln!("harness failure: could not serialize v2 result: {error}");
            ExitCode::from(EXIT_HARNESS_FAILURE)
        }
    }
}

fn is_repne_addr32_string(bytes: &[u8]) -> bool {
    (3..=bytes.len().min(5)).any(|length| {
        let candidate = &bytes[..length];
        let Some((&opcode, prefixes)) = candidate.split_last() else {
            return false;
        };
        if !matches!(opcode, 0xae | 0xa6 | 0xaf | 0xa7) {
            return false;
        }
        if matches!(opcode, 0xae | 0xa6) {
            return matches!(prefixes, [0xf2, 0x67] | [0x67, 0xf2]);
        }
        matches!(
            prefixes,
            [0xf2, 0x67]
                | [0x67, 0xf2]
                | [0xf2, 0x67, 0x66]
                | [0x67, 0xf2, 0x66]
                | [0xf2, 0x48..=0x4f, 0x67]
                | [0xf2, 0x67, 0x48..=0x4f]
                | [0x67, 0xf2, 0x48..=0x4f]
                | [0xf2, 0x67, 0x48..=0x4f, 0x66]
                | [0xf2, 0x67, 0x66, 0x48..=0x4f]
        )
    })
}

fn execute_fixture_v2(
    loaded: &od_testkit::v2::LoadedFixture,
    memory: &mut od_testkit::memory::FlatMemory,
) -> od_testkit::v2::RunResult {
    use od_isa::execute::{
        CmppdControls, CmppdMemoryRaxControls, CmppsControls, CmppsMemoryRaxControls,
        CmpsdControls, CmpsdMemoryRaxControls, CmpssControls, CmpssMemoryRaxControls,
        ComisdMemoryInvalidRaxControls, ComisdMemoryRaxControls, ComisdUcomisdControls,
        ComissMemoryInvalidRaxControls, ComissUcomissControls, Cr0Profile, Cr4Profile,
        Cvtdq2pdControls, Cvtdq2pdMemoryControls, Cvtdq2psControls, Cvtdq2psMemoryControls,
        Cvtdq2psMemoryUnmaskedControls, Cvtpd2dqControls, Cvtps2dqControls, Cvtps2pdControls,
        Cvtsd2siMemoryR32Controls, Cvtsd2siMemoryR32UnmaskedControls, Cvtsd2siMemoryR64Controls,
        Cvtsd2siRegistersControls, Cvtsi2sdR32Controls, Cvtsi2sdR64Controls,
        Cvtsi2sdR64MemoryControls, Cvtsi2ssR32MemoryControls, Cvtsi2ssR64MemoryControls,
        Cvtsi2ssRegistersControls, Cvtss2sdControls, Cvtss2siMemoryR32Controls,
        Cvtss2siMemoryR32UnmaskedControls, Cvtss2siMemoryR64Controls, Cvtss2siRegistersControls,
        Cvttsd2siMemoryR32Controls, Cvttsd2siMemoryR32UnmaskedControls, Cvttsd2siMemoryR64Controls,
        Cvttss2siMemoryR32Controls, Cvttss2siMemoryR32UnmaskedControls, Cvttss2siMemoryR64Controls,
        DivssMemoryRaxUnmaskedControls, Fxrstor64Cr0Controls, Fxsave64Cr0Controls,
        MaxpdUnmaskedControls, MaxpsUnmaskedControls, MaxsdMemoryRaxControls,
        MaxsdMemoryUnmaskedRaxControls, MaxsdUnmaskedControls, MaxssMemoryRaxControls,
        MaxssMemoryUnmaskedRaxControls, MaxssUnmaskedControls, MinpdUnmaskedControls,
        MinpsUnmaskedControls, MinsdMemoryRaxControls, MinsdMemoryUnmaskedRaxControls,
        MinsdUnmaskedControls, MinssInvalidControls, MinssMemoryRaxControls,
        MinssMemoryUnmaskedRaxControls, RdtscControls, RunConfig, RunExit,
        UcomisdMemoryInvalidRaxControls, UcomissMemoryInvalidRaxControls, XorpdPrerequisiteState,
        run, run_with_cli_profile, run_with_cmppd_memory_rax_controls,
        run_with_cmppd_register_controls, run_with_cmpps_memory_rax_controls,
        run_with_cmpps_register_controls, run_with_cmpsd_memory_rax_controls,
        run_with_cmpsd_register_controls, run_with_cmpss_memory_rax_controls,
        run_with_cmpss_register_controls, run_with_comisd_memory_invalid_rax_controls,
        run_with_comisd_memory_rax_controls, run_with_comisd_ucomisd_register_controls,
        run_with_comiss_memory_invalid_rax_controls, run_with_comiss_memory_rax_controls,
        run_with_comiss_ucomiss_register_controls, run_with_cr0_profile,
        run_with_cvtdq2pd_controls, run_with_cvtdq2pd_memory_controls,
        run_with_cvtdq2pd_register_controls, run_with_cvtdq2ps_memory_controls,
        run_with_cvtdq2ps_memory_unmasked_controls, run_with_cvtdq2ps_register_controls,
        run_with_cvtps2dq_register_controls, run_with_cvtps2pd_register_controls,
        run_with_cvtsd2si_r32_memory_controls, run_with_cvtsd2si_r32_memory_unmasked_controls,
        run_with_cvtsd2si_r64_memory_controls, run_with_cvtsd2si_registers_controls,
        run_with_cvtsi2sd_r32_controls, run_with_cvtsi2sd_r32_memory_controls,
        run_with_cvtsi2sd_r64_controls, run_with_cvtsi2sd_r64_memory_controls,
        run_with_cvtsi2sd_registers_controls, run_with_cvtsi2ss_r32_memory_controls,
        run_with_cvtsi2ss_r64_memory_controls, run_with_cvtsi2ss_registers_controls,
        run_with_cvtss2sd_register_controls, run_with_cvtss2si_r32_memory_controls,
        run_with_cvtss2si_r32_memory_unmasked_controls, run_with_cvtss2si_r64_memory_controls,
        run_with_cvtss2si_registers_controls, run_with_cvttsd2si_r32_memory_controls,
        run_with_cvttsd2si_r32_memory_unmasked_controls, run_with_cvttsd2si_r64_memory_controls,
        run_with_cvttss2si_r32_memory_controls, run_with_cvttss2si_r32_memory_unmasked_controls,
        run_with_cvttss2si_r64_memory_controls, run_with_divss_memory_rax_unmasked_controls,
        run_with_efer_rdmsr_profile, run_with_fxrstor64_cr0_controls,
        run_with_fxsave64_cr0_controls, run_with_halt_profile, run_with_kernel_gs_base_profile,
        run_with_maxpd_memory_rax_controls, run_with_maxpd_unmasked_controls,
        run_with_maxps_unmasked_controls, run_with_maxsd_memory_rax_controls,
        run_with_maxsd_memory_unmasked_rax_controls, run_with_maxsd_unmasked_controls,
        run_with_maxss_memory_rax_controls, run_with_maxss_memory_unmasked_rax_controls,
        run_with_maxss_unmasked_controls, run_with_minpd_memory_rax_controls,
        run_with_minpd_memory_unmasked_rax_controls, run_with_minpd_unmasked_controls,
        run_with_minps_unmasked_controls, run_with_minsd_memory_rax_controls,
        run_with_minsd_memory_unmasked_rax_controls, run_with_minsd_unmasked_controls,
        run_with_minss_invalid_controls, run_with_minss_memory_rax_controls,
        run_with_minss_memory_unmasked_rax_controls, run_with_minss_unmasked_denormal_controls,
        run_with_msr_profile, run_with_rdtsc_source, run_with_rep_continuation,
        run_with_sep_profile, run_with_sti_profile, run_with_swapgs_profile,
        run_with_ucomisd_memory_invalid_rax_controls, run_with_ucomisd_memory_rax_controls,
        run_with_ucomiss_memory_invalid_rax_controls, run_with_ucomiss_memory_rax_controls,
        run_with_xorpd_prerequisites,
    };
    use od_testkit::v2;
    use std::time::{Duration, Instant};

    let mut state = loaded
        .fixture
        .initial_state
        .to_cpu_for(loaded.fixture.profile)
        .expect("validated fixture state converts to CPU state");
    let start = Instant::now();
    let limit = Duration::from_millis(u64::from(loaded.fixture.wall_timeout_ms));
    let mut timed_out = false;
    // A cooperative deadline is checked at the same instruction boundaries as
    // STOP, before budget/fetch. It cannot interrupt a stalled backend call.
    let context = if matches!(
        loaded.fixture.profile,
        v2::Profile::LongCliV1
            | v2::Profile::LongStiV1
            | v2::Profile::LongHltV1
            | v2::Profile::LongIretqCpl0ValidV1
            | v2::Profile::LongLretqCpl0ValidV1
            | v2::Profile::LongCr0FpInitV1
            | v2::Profile::LongCr4FpInitV1
            | v2::Profile::LongCr0Cr4FpInitV1
            | v2::Profile::LongCr0Cr4FpInitFxsave64V1
            | v2::Profile::LongCr0Cr4FpInitFxrstor64V1
            | v2::Profile::LongCr0Cr4FpInitFxrstor64MinssV1
            | v2::Profile::LongEferRdmsrV1
            | v2::Profile::LongCvttpd2piMemoryRaxV1
            | v2::Profile::LongCvtpd2piMemoryRaxV1
    ) {
        let cpl = if loaded.fixture.profile == v2::Profile::LongEferRdmsrV1 {
            loaded.fixture.efer_cpl.expect("validated EFER CPL")
        } else {
            loaded.fixture.cli_cpl.expect("validated CLI CPL")
        };
        let privilege = match cpl {
            v2::CliCpl::Cpl0 => od_isa::memory::PrivilegeLevel::Ring0,
            v2::CliCpl::Cpl1 => od_isa::memory::PrivilegeLevel::Ring1,
            v2::CliCpl::Cpl2 => od_isa::memory::PrivilegeLevel::Ring2,
            v2::CliCpl::Cpl3 => od_isa::memory::PrivilegeLevel::Ring3,
        };
        od_isa::memory::AccessContext {
            privilege,
            ..od_isa::memory::AccessContext::default()
        }
    } else if matches!(
        loaded.fixture.profile,
        v2::Profile::LongNullDsEsV1
            | v2::Profile::LongFsBaseMsrV1
            | v2::Profile::LongSwapgsV1
            | v2::Profile::LongKernelGsBaseV1
    ) {
        od_isa::memory::AccessContext {
            privilege: od_isa::memory::PrivilegeLevel::Ring0,
            ..od_isa::memory::AccessContext::default()
        }
    } else {
        od_isa::memory::AccessContext::default()
    };
    let config = RunConfig {
        instruction_budget: loaded.fixture.instruction_budget,
        stop_rip: loaded.fixture.stop_rip.map(HexU64::get),
        context,
    };
    let timeout = || {
        timed_out = start.elapsed() >= limit;
        timed_out
    };
    let mut rdtsc_source_calls = None;
    let entry_bytes = {
        let mut bytes = Vec::with_capacity(5);
        for offset in 0..5u64 {
            let Some(address) = state.rip.checked_add(offset) else {
                break;
            };
            let Some(region) = loaded.fixture.memory.iter().find(|region| {
                let base = region.guest_address.get();
                region.permissions.execute
                    && address >= base
                    && address - base < u64::from(region.length)
            }) else {
                break;
            };
            let Ok(region_bytes) = od_testkit::v2::decode_bytes(&region.initial_bytes_hex) else {
                break;
            };
            let offset = usize::try_from(address - region.guest_address.get()).ok();
            let Some(byte) = offset.and_then(|index| region_bytes.get(index)) else {
                break;
            };
            bytes.push(*byte);
        }
        (!bytes.is_empty()).then_some(bytes)
    };
    let execution = if entry_bytes.as_deref().is_some_and(is_repne_addr32_string) {
        let mut continuation = None;
        run_with_rep_continuation(
            &mut state,
            memory,
            config,
            od_isa::INTEGER_FLAGS,
            &mut continuation,
            timeout,
        )
        .expect("fixture supplies a valid fresh REP continuation boundary")
    } else if loaded.fixture.profile == v2::Profile::LongEferRdmsrV1 {
        run_with_efer_rdmsr_profile(
            &mut state,
            memory,
            config,
            loaded
                .fixture
                .efer_value
                .expect("validated EFER value")
                .get(),
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongFsBaseMsrV1 {
        run_with_msr_profile(
            &mut state,
            memory,
            config,
            &od_isa::msr::MsrProfile::FsBaseV1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSepDisabledV1 {
        run_with_sep_profile(
            &mut state,
            memory,
            config,
            &od_isa::sep::SepProfile::SepDisabledV1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSwapgsV1 {
        run_with_swapgs_profile(
            &mut state,
            memory,
            config,
            &od_isa::SwapgsProfile::SwapgsV1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCliV1 {
        run_with_cli_profile(
            &mut state,
            memory,
            config,
            &od_isa::CliProfile::NonPviLong64V1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongStiV1 {
        run_with_sti_profile(
            &mut state,
            memory,
            config,
            &od_isa::StiProfile::NonPviLong64V1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongHltV1 {
        run_with_halt_profile(
            &mut state,
            memory,
            config,
            &od_isa::HaltProfile::Long64V1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCr0FpInitV1 {
        run_with_cr0_profile(
            &mut state,
            memory,
            config,
            Cr0Profile::FpInitLong64V1,
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCr0Cr4FpInitFxrstor64MinssV1 {
        od_isa::execute::run_with_cr4_fxrstor64_minss_profile(&mut state, memory, config, timeout)
    } else if matches!(
        loaded.fixture.profile,
        v2::Profile::LongCr4FpInitV1
            | v2::Profile::LongCr0Cr4FpInitV1
            | v2::Profile::LongCr0Cr4FpInitFxsave64V1
            | v2::Profile::LongCr0Cr4FpInitFxrstor64V1
    ) {
        od_isa::execute::run_with_cr4_profile(
            &mut state,
            memory,
            config,
            match loaded.fixture.profile {
                v2::Profile::LongCr0Cr4FpInitFxsave64V1 => Cr4Profile::FpInitThenFxsave64Long64V1,
                v2::Profile::LongCr0Cr4FpInitFxrstor64V1 => Cr4Profile::FpInitThenFxrstor64Long64V1,
                _ => Cr4Profile::FpInitLong64V1,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongIretqCpl0ValidV1 {
        use od_isa::execute::RunResult as CpuRunResult;
        let execution = od_isa::run_with_iretq_profile(
            &mut state,
            memory,
            config,
            od_isa::INTEGER_FLAGS,
            od_isa::IretqProfile::SameCpl0ValidFrameV1,
            timeout,
        );
        let exit = match execution.exit {
            od_isa::IretqRunExit::StopAddress => RunExit::StopAddress,
            od_isa::IretqRunExit::StopRequested => RunExit::StopRequested,
            od_isa::IretqRunExit::InstructionBudgetExhausted => RunExit::InstructionBudgetExhausted,
            od_isa::IretqRunExit::Unsupported => RunExit::Unsupported { opcode: 0xcf },
            od_isa::IretqRunExit::Fault(fault) => RunExit::Fault(fault),
            od_isa::IretqRunExit::ReadAborted { phase, cause } => {
                RunExit::MemoryError(od_isa::memory::MemoryError::Backend(format!(
                    "IRETQ {phase:?} read abort: {cause:?}"
                )))
            }
        };
        CpuRunResult {
            exit,
            instructions_executed: execution.instructions_executed,
            rflags_defined: execution.rflags_defined,
        }
    } else if loaded.fixture.profile == v2::Profile::LongLretqCpl0ValidV1 {
        use od_isa::execute::RunResult as CpuRunResult;
        let execution = od_isa::run_with_lretq_profile(
            &mut state,
            memory,
            config,
            od_isa::INTEGER_FLAGS,
            od_isa::LretqProfile::SameCpl0ValidFrameV1,
            timeout,
        );
        let exit = match execution.exit {
            od_isa::LretqRunExit::StopAddress => RunExit::StopAddress,
            od_isa::LretqRunExit::StopRequested => RunExit::StopRequested,
            od_isa::LretqRunExit::InstructionBudgetExhausted => RunExit::InstructionBudgetExhausted,
            od_isa::LretqRunExit::Unsupported => RunExit::Unsupported { opcode: 0xcb },
            od_isa::LretqRunExit::Fault(fault) => RunExit::Fault(fault),
            od_isa::LretqRunExit::ReadAborted { phase, cause } => {
                RunExit::MemoryError(od_isa::memory::MemoryError::Backend(format!(
                    "LRETQ {phase:?} read abort: {cause:?}"
                )))
            }
        };
        CpuRunResult {
            exit,
            instructions_executed: execution.instructions_executed,
            rflags_defined: execution.rflags_defined,
        }
    } else if loaded.fixture.profile == v2::Profile::LongKernelGsBaseV1 {
        run_with_kernel_gs_base_profile(&mut state, memory, config, timeout)
    } else if loaded.fixture.profile == v2::Profile::LongRdtscV1 {
        let controls = loaded
            .fixture
            .rdtsc_controls
            .expect("validated RDTSC profile has explicit source and control state");
        let mut calls = 0u64;
        let value = controls.source_value.get();
        let mut source = || {
            calls += 1;
            value
        };
        let execution = run_with_rdtsc_source(
            &mut state,
            memory,
            config,
            RdtscControls {
                cr4_tsd: controls.cr4_tsd,
            },
            &mut source,
            timeout,
        );
        rdtsc_source_calls = Some(calls);
        execution
    } else if loaded.fixture.profile == v2::Profile::LongXorpdPrerequisitesV1 {
        let controls = loaded
            .fixture
            .xorpd_prerequisites
            .expect("validated XORPD profile has explicit prerequisite state");
        run_with_xorpd_prerequisites(
            &mut state,
            memory,
            config,
            XorpdPrerequisiteState {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongFxsave64Cr0GatesV1 {
        let controls = loaded
            .fixture
            .fxsave64_cr0_controls
            .expect("validated FXSAVE64 profile has explicit CR0 controls");
        run_with_fxsave64_cr0_controls(
            &mut state,
            memory,
            config,
            Fxsave64Cr0Controls {
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongFxrstor64Cr0GatesV1 {
        let controls = loaded
            .fixture
            .fxrstor64_cr0_controls
            .expect("validated FXRSTOR64 profile has explicit CR0 controls");
        run_with_fxrstor64_cr0_controls(
            &mut state,
            memory,
            config,
            Fxrstor64Cr0Controls {
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinssInvalidControlsV1 {
        let controls = loaded
            .fixture
            .minss_invalid_controls
            .expect("validated MINSS profile has explicit controls");
        run_with_minss_invalid_controls(
            &mut state,
            memory,
            config,
            MinssInvalidControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinssUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .minss_invalid_controls
            .expect("validated MINSS profile has explicit controls");
        run_with_minss_unmasked_denormal_controls(
            &mut state,
            memory,
            config,
            MinssInvalidControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxssUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .maxss_unmasked_controls
            .expect("validated MAXSS profile has explicit controls");
        run_with_maxss_unmasked_controls(
            &mut state,
            memory,
            config,
            MaxssUnmaskedControls {
                cr0_mp: true,
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinsdUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .minsd_unmasked_controls
            .expect("validated MINSD profile has explicit controls");
        run_with_minsd_unmasked_controls(
            &mut state,
            memory,
            config,
            MinsdUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxsdUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .maxsd_unmasked_controls
            .expect("validated MAXSD profile has explicit controls");
        run_with_maxsd_unmasked_controls(
            &mut state,
            memory,
            config,
            MaxsdUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpdUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .minpd_unmasked_controls
            .expect("validated MINPD profile has explicit controls");
        run_with_minpd_unmasked_controls(
            &mut state,
            memory,
            config,
            MinpdUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpsUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .minps_unmasked_controls
            .expect("validated MINPS profile has explicit controls");
        run_with_minps_unmasked_controls(
            &mut state,
            memory,
            config,
            MinpsUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpsUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .maxps_unmasked_controls
            .expect("validated MAXPS profile has explicit controls");
        run_with_maxps_unmasked_controls(
            &mut state,
            memory,
            config,
            MaxpsUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpdUnmaskedDenormalV1 {
        let controls = loaded
            .fixture
            .maxpd_unmasked_controls
            .expect("validated MAXPD profile has explicit controls");
        run_with_maxpd_unmasked_controls(
            &mut state,
            memory,
            config,
            MaxpdUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .maxpd_unmasked_controls
            .expect("validated MAXPD m128 unmasked controls");
        od_isa::execute::run_with_maxpd_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MaxpdMemoryUnmaskedRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtdq2pdMemoryV1 {
        let controls = loaded
            .fixture
            .cvtdq2pd_memory_controls
            .expect("validated CVTDQ2PD m64 profile has explicit controls");
        run_with_cvtdq2pd_memory_controls(
            &mut state,
            memory,
            config,
            Cvtdq2pdMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if matches!(
        loaded.fixture.profile,
        v2::Profile::LongCvtdq2pdRegExactV1 | v2::Profile::LongCvtdq2pdRegistersV1
    ) {
        let controls = loaded
            .fixture
            .cvtdq2pd_controls
            .expect("validated CVTDQ2PD profile has explicit controls");
        let run = if loaded.fixture.profile == v2::Profile::LongCvtdq2pdRegExactV1 {
            run_with_cvtdq2pd_controls
        } else {
            run_with_cvtdq2pd_register_controls
        };
        run(
            &mut state,
            memory,
            config,
            Cvtdq2pdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtdq2psMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtdq2ps_memory_controls
            .expect("validated CVTDQ2PS m128 controls");
        run_with_cvtdq2ps_memory_controls(
            &mut state,
            memory,
            config,
            Cvtdq2psMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtdq2psMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvtdq2ps_m128_unmasked_controls
            .expect("validated CVTDQ2PS m128 unmasked controls");
        run_with_cvtdq2ps_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvtdq2psMemoryUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtdq2psRegistersV1 {
        let controls = loaded
            .fixture
            .cvtdq2ps_controls
            .expect("validated CVTDQ2PS controls");
        run_with_cvtdq2ps_register_controls(
            &mut state,
            memory,
            config,
            Cvtdq2psControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2dqRegistersV1 {
        let controls = loaded
            .fixture
            .cvtps2dq_controls
            .expect("validated CVTPS2DQ controls");
        run_with_cvtps2dq_register_controls(
            &mut state,
            memory,
            config,
            Cvtps2dqControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttps2dqRegistersV1 {
        let controls = loaded
            .fixture
            .cvttps2dq_controls
            .expect("validated CVTTPS2DQ controls");
        run_with_cvttps2dq_register_controls(
            &mut state,
            memory,
            config,
            Cvttps2dqControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2dqMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtps2dq_m128_controls
            .expect("validated CVTPS2DQ m128 controls");
        run_with_cvtps2dq_memory_controls(
            &mut state,
            memory,
            config,
            Cvtps2dqMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2dqMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvtps2dq_m128_unmasked_controls
            .expect("validated unmasked CVTPS2DQ m128 controls");
        run_with_cvtps2dq_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvtps2dqMemoryUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttps2dqMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvttps2dq_m128_unmasked_controls
            .expect("validated unmasked CVTTPS2DQ m128 controls");
        run_with_cvttps2dq_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvttps2dqMemoryUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttps2dqMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttps2dq_m128_controls
            .expect("validated CVTTPS2DQ m128 controls");
        run_with_cvttps2dq_memory_controls(
            &mut state,
            memory,
            config,
            Cvttps2dqMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttpd2dqMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttpd2dq_m128_controls
            .expect("validated CVTTPD2DQ m128 controls");
        run_with_cvttpd2dq_memory_controls(
            &mut state,
            memory,
            config,
            Cvttpd2dqMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2dqMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvtpd2dq_m128_unmasked_controls
            .expect("validated unmasked CVTPD2DQ m128 controls");
        run_with_cvtpd2dq_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvtpd2dqMemoryUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttpd2dqMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvttpd2dq_m128_unmasked_controls
            .expect("validated unmasked CVTTPD2DQ m128 controls");
        run_with_cvttpd2dq_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvttpd2dqMemoryUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2dqMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtpd2dq_m128_controls
            .expect("validated CVTPD2DQ m128 controls");
        run_with_cvtpd2dq_memory_controls(
            &mut state,
            memory,
            config,
            Cvtpd2dqMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2dqRegistersV1 {
        let controls = loaded
            .fixture
            .cvtpd2dq_controls
            .expect("validated CVTPD2DQ controls");
        run_with_cvtpd2dq_register_controls(
            &mut state,
            memory,
            config,
            Cvtpd2dqControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttpd2dqRegistersV1 {
        let controls = loaded
            .fixture
            .cvttpd2dq_controls
            .expect("validated CVTTPD2DQ controls");
        run_with_cvttpd2dq_register_controls(
            &mut state,
            memory,
            config,
            Cvttpd2dqControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtssRegistersV1 {
        let controls = loaded
            .fixture
            .sqrtss_controls
            .expect("validated SQRTSS controls");
        run_with_sqrtss_register_controls(
            &mut state,
            memory,
            config,
            SqrtssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtsdRegistersV1 {
        let controls = loaded
            .fixture
            .sqrtsd_controls
            .expect("validated SQRTSD controls");
        run_with_sqrtsd_register_controls(
            &mut state,
            memory,
            config,
            SqrtsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpsRegistersV1 {
        let controls = loaded
            .fixture
            .sqrtps_controls
            .expect("validated SQRTPS controls");
        run_with_sqrtps_register_controls(
            &mut state,
            memory,
            config,
            SqrtpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpdRegistersV1 {
        let controls = loaded
            .fixture
            .sqrtpd_controls
            .expect("validated SQRTPD controls");
        run_with_sqrtpd_register_controls(
            &mut state,
            memory,
            config,
            SqrtpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpdRegistersV1 {
        let controls = loaded
            .fixture
            .subpd_controls
            .expect("validated SUBPD controls");
        run_with_subpd_register_controls(
            &mut state,
            memory,
            config,
            SubpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .subpd_controls
            .expect("validated SUBPD m128 controls");
        run_with_subpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            SubpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .subpd_memory_rax_unmasked_controls
            .expect("validated unmasked SUBPD m128 controls");
        run_with_subpd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SubpdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .mulpd_controls
            .expect("validated MULPD m128 controls");
        run_with_mulpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            MulpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .mulpd_memory_rax_unmasked_controls
            .expect("validated unmasked MULPD m128 controls");
        run_with_mulpd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            MulpdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulpdRegistersV1 {
        let controls = loaded
            .fixture
            .mulpd_controls
            .expect("validated MULPD controls");
        run_with_mulpd_register_controls(
            &mut state,
            memory,
            config,
            MulpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpdRegistersV1 {
        let controls = loaded
            .fixture
            .addpd_controls
            .expect("validated ADDPD controls");
        run_with_addpd_register_controls(
            &mut state,
            memory,
            config,
            AddpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .addpd_controls
            .expect("validated ADDPD m128 controls");
        run_with_addpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            AddpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .addpd_memory_rax_unmasked_controls
            .expect("validated unmasked ADDPD m128 controls");
        run_with_addpd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            AddpdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2psRegistersV1 {
        let controls = loaded
            .fixture
            .cvtpd2ps_controls
            .expect("validated CVTPD2PS controls");
        run_with_cvtpd2ps_register_controls(
            &mut state,
            memory,
            config,
            Cvtpd2psControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddsdRegistersV1 {
        let controls = loaded
            .fixture
            .addsd_controls
            .expect("validated ADDSD controls");
        run_with_addsd_register_controls(
            &mut state,
            memory,
            config,
            AddsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddssRegistersV1 {
        let controls = loaded
            .fixture
            .addss_controls
            .expect("validated ADDSS controls");
        run_with_addss_register_controls(
            &mut state,
            memory,
            config,
            AddssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpsRegistersV1 {
        let controls = loaded
            .fixture
            .addps_controls
            .expect("validated ADDPS controls");
        run_with_addps_register_controls(
            &mut state,
            memory,
            config,
            AddpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .divpd_controls
            .expect("validated DIVPD memory controls");
        run_with_divpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            DivpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .divpd_memory_rax_unmasked_controls
            .expect("validated unmasked DIVPD memory controls");
        run_with_divpd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            DivpdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivpdRegistersV1 {
        let controls = loaded
            .fixture
            .divpd_controls
            .expect("validated DIVPD controls");
        run_with_divpd_register_controls(
            &mut state,
            memory,
            config,
            DivpdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivsdRegistersV1 {
        let controls = loaded
            .fixture
            .divsd_controls
            .expect("validated DIVSD controls");
        run_with_divsd_register_controls(
            &mut state,
            memory,
            config,
            DivsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivssRegistersV1 {
        let controls = loaded
            .fixture
            .divss_controls
            .expect("validated DIVSS controls");
        run_with_divss_register_controls(
            &mut state,
            memory,
            config,
            DivssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivssMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .divss_memory_rax_unmasked_controls
            .expect("validated unmasked DIVSS memory controls");
        run_with_divss_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            DivssMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .divsd_controls
            .expect("validated DIVSD memory controls");
        run_with_divsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            DivsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivsdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .divsd_memory_rax_unmasked_controls
            .expect("validated unmasked DIVSD memory controls");
        run_with_divsd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            DivsdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .divss_controls
            .expect("validated DIVSS memory controls");
        run_with_divss_memory_rax_controls(
            &mut state,
            memory,
            config,
            DivssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongDivpsMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .divps_memory_rax_unmasked_controls
            .expect("unmasked DIVPS memory controls validated");
        run_with_divps_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            DivpsMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if matches!(
        loaded.fixture.profile,
        v2::Profile::LongDivpsRegistersV1 | v2::Profile::LongDivpsMemoryRaxV1
    ) {
        let controls = loaded
            .fixture
            .divps_controls
            .expect("validated DIVPS controls");
        run_with_divps_register_controls(
            &mut state,
            memory,
            config,
            DivpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulsdRegistersV1 {
        let controls = loaded
            .fixture
            .mulsd_controls
            .expect("validated MULSD controls");
        run_with_mulsd_register_controls(
            &mut state,
            memory,
            config,
            MulsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulssRegistersV1 {
        let controls = loaded
            .fixture
            .mulss_controls
            .expect("validated MULSS controls");
        run_with_mulss_register_controls(
            &mut state,
            memory,
            config,
            MulssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .mulss_controls
            .expect("validated MULSS memory controls");
        run_with_mulss_memory_rax_controls(
            &mut state,
            memory,
            config,
            MulssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulssMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .mulss_memory_rax_unmasked_controls
            .expect("unmasked MULSS memory controls validated");
        run_with_mulss_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            MulssMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .mulsd_controls
            .expect("validated MULSD memory controls");
        run_with_mulsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            MulsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if matches!(
        loaded.fixture.profile,
        v2::Profile::LongMulpsRegistersV1 | v2::Profile::LongMulpsMemoryRaxV1
    ) {
        let controls = loaded
            .fixture
            .mulps_controls
            .expect("validated MULPS controls");
        run_with_mulps_register_controls(
            &mut state,
            memory,
            config,
            MulpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubsdRegistersV1 {
        let controls = loaded
            .fixture
            .subsd_controls
            .expect("validated SUBSD controls");
        run_with_subsd_register_controls(
            &mut state,
            memory,
            config,
            SubsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulsdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .mulsd_memory_rax_unmasked_controls
            .expect("validated unmasked MULSD memory controls");
        run_with_mulsd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            MulsdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubsdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .subsd_memory_rax_unmasked_controls
            .expect("validated unmasked SUBSD memory controls");
        run_with_subsd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SubsdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .subsd_controls
            .expect("validated SUBSD memory controls");
        run_with_subsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            SubsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubssRegistersV1 {
        let controls = loaded
            .fixture
            .subss_controls
            .expect("validated SUBSS controls");
        run_with_subss_register_controls(
            &mut state,
            memory,
            config,
            SubssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .subss_controls
            .expect("validated SUBSS memory controls");
        run_with_subss_memory_rax_controls(
            &mut state,
            memory,
            config,
            SubssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpsRegistersV1 {
        let controls = loaded
            .fixture
            .subps_controls
            .expect("validated SUBPS controls");
        run_with_subps_register_controls(
            &mut state,
            memory,
            config,
            SubpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .subps_controls
            .expect("validated SUBPS m128 controls");
        run_with_subps_register_controls(
            &mut state,
            memory,
            config,
            SubpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2pdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtps2pd_m64_controls
            .expect("validated CVTPS2PD m64 controls");
        run_with_cvtps2pd_memory_controls(
            &mut state,
            memory,
            config,
            Cvtps2pdMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2sdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtss2sd_m32_controls
            .expect("validated CVTSS2SD m32 controls");
        run_with_cvtss2sd_memory_controls(
            &mut state,
            memory,
            config,
            Cvtss2sdMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2pdRegistersV1 {
        let controls = loaded
            .fixture
            .cvtps2pd_controls
            .expect("validated CVTPS2PD controls");
        run_with_cvtps2pd_register_controls(
            &mut state,
            memory,
            config,
            Cvtps2pdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComissUcomissRegistersV1 {
        let controls = loaded
            .fixture
            .comiss_ucomiss_controls
            .expect("validated COMISS/UCOMISS controls");
        run_with_comiss_ucomiss_register_controls(
            &mut state,
            memory,
            config,
            ComissUcomissControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmpssRegistersV1 {
        let controls = loaded
            .fixture
            .cmpss_controls
            .expect("validated CMPSS controls");
        run_with_cmpss_register_controls(
            &mut state,
            memory,
            config,
            CmpssControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmpssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cmpss_memory_rax_controls
            .expect("validated CMPSS m32 controls");
        run_with_cmpss_memory_rax_controls(
            &mut state,
            memory,
            config,
            CmpssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmpsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cmpsd_memory_rax_controls
            .expect("validated CMPSD m64 controls");
        run_with_cmpsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            CmpsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmppdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cmppd_memory_rax_controls
            .expect("validated CMPPD m128 controls");
        run_with_cmppd_memory_rax_controls(
            &mut state,
            memory,
            config,
            CmppdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinsdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .minsd_unmasked_controls
            .expect("validated MINSD memory unmasked profile has controls");
        run_with_minsd_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            MinsdMemoryUnmaskedRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .minsd_memory_rax_controls
            .expect("validated MINSD m64 controls");
        run_with_minsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            MinsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .maxss_memory_rax_controls
            .expect("validated MAXSS m32 controls");
        run_with_maxss_memory_rax_controls(
            &mut state,
            memory,
            config,
            MaxssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxssMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .maxss_memory_unmasked_rax_controls
            .expect("validated S2-38n MAXSS m32 controls");
        run_with_maxss_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            MaxssMemoryUnmaskedRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr0_mp: controls.cr0_mp,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .minss_memory_rax_controls
            .expect("validated MINSS m32 controls");
        run_with_minss_memory_rax_controls(
            &mut state,
            memory,
            config,
            MinssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinssMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .minss_memory_unmasked_rax_controls
            .expect("validated S2-38m MINSS m32 controls");
        run_with_minss_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            MinssMemoryUnmaskedRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddsdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .addsd_memory_rax_unmasked_controls
            .expect("validated S2-38ad ADDSD m64 controls");
        run_with_addsd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            AddsdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .addsd_memory_rax_controls
            .expect("validated ADDSD m64 controls");
        run_with_addsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            AddsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubssMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .subss_memory_rax_unmasked_controls
            .expect("validated unmasked SUBSS m32 controls");
        run_with_subss_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SubssMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .addss_memory_rax_controls
            .expect("validated ADDSS m32 controls");
        run_with_addss_memory_rax_controls(
            &mut state,
            memory,
            config,
            AddssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddssMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .addss_memory_rax_unmasked_controls
            .expect("validated unmasked ADDSS m32 controls");
        run_with_addss_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            AddssMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxsdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .maxsd_unmasked_controls
            .expect("validated S2-38p MAXSD m64 controls");
        run_with_maxsd_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            MaxsdMemoryUnmaskedRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .maxsd_memory_rax_controls
            .expect("validated MAXSD m64 controls");
        run_with_maxsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            MaxsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpdMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .minpd_unmasked_controls
            .expect("validated MINPD m128 unmasked controls");
        run_with_minpd_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MinpdMemoryUnmaskedRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .minpd_memory_rax_controls
            .expect("validated MINPD m128 controls");
        run_with_minpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MinpdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpsMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .minps_unmasked_controls
            .expect("validated MINPS m128 unmasked controls");
        run_with_minps_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MinpsMemoryUnmaskedRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMinpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .minps_memory_rax_controls
            .expect("validated MINPS m128 controls");
        run_with_minps_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MinpsMemoryRaxControls {
                sse_available: controls.sse_available,
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .sqrtps_memory_rax_controls
            .expect("validated SQRTPS m128 controls");
        run_with_sqrtps_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::SqrtpsMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpsMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .sqrtps_memory_rax_unmasked_controls
            .expect("validated unmasked SQRTPS m128 controls");
        run_with_sqrtps_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::SqrtpsMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongRcppsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .rcpps_memory_rax_controls
            .expect("validated RCPPS m128 controls");
        od_isa::execute::run_with_rcpps_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::RcppsMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongRcpssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .rcpss_memory_rax_controls
            .expect("validated RCPSS m32 controls");
        od_isa::execute::run_with_rcpss_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::RcpssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongRsqrtpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .rsqrtps_memory_rax_controls
            .expect("validated RSQRTPS m128 controls");
        od_isa::execute::run_with_rsqrtps_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::RsqrtpsMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongRsqrtssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .rsqrtss_memory_rax_controls
            .expect("validated RSQRTSS m32 controls");
        od_isa::execute::run_with_rsqrtss_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::RsqrtssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpsMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .addps_memory_rax_unmasked_controls
            .expect("validated unmasked ADDPS m128 controls");
        run_with_addps_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            AddpsMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSubpsMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .subps_memory_rax_unmasked_controls
            .expect("validated unmasked SUBPS m128 controls");
        run_with_subps_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SubpsMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMulpsMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .mulps_memory_rax_unmasked_controls
            .expect("validated unmasked MULPS m128 controls");
        run_with_mulps_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            MulpsMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongAddpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .addps_memory_rax_controls
            .expect("validated ADDPS m128 controls");
        run_with_addps_register_controls(
            &mut state,
            memory,
            config,
            AddpsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: true,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .sqrtss_memory_rax_controls
            .expect("validated SQRTSS m32 controls");
        run_with_sqrtss_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::SqrtssMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtssMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .sqrtss_memory_rax_unmasked_controls
            .expect("validated unmasked SQRTSS m32 controls");
        run_with_sqrtss_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SqrtssMemoryRaxUnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtsdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .sqrtsd_memory_rax_controls
            .expect("validated SQRTSD m64 controls");
        run_with_sqrtsd_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::SqrtsdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtsdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .sqrtsd_memory_rax_unmasked_controls
            .expect("validated unmasked SQRTSD m64 controls");
        run_with_sqrtsd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SqrtsdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .sqrtpd_memory_rax_controls
            .expect("validated SQRTPD m128 controls");
        run_with_sqrtpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::SqrtpdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongSqrtpdMemoryRaxUnmaskedV1 {
        let controls = loaded
            .fixture
            .sqrtpd_memory_rax_unmasked_controls
            .expect("validated unmasked SQRTPD m128 controls");
        run_with_sqrtpd_memory_rax_unmasked_controls(
            &mut state,
            memory,
            config,
            SqrtpdMemoryRaxUnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .maxpd_memory_rax_controls
            .expect("validated MAXPD m128 controls");
        run_with_maxpd_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MaxpdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpsMemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .maxps_unmasked_controls
            .expect("validated MAXPS m128 unmasked controls");
        od_isa::execute::run_with_maxps_memory_unmasked_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MaxpsMemoryUnmaskedRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongMaxpsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .maxps_memory_rax_controls
            .expect("validated MAXPS m128 controls");
        run_with_maxps_memory_rax_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::MaxpsMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmppsMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cmpps_memory_rax_controls
            .expect("validated CMPPS m128 controls");
        run_with_cmpps_memory_rax_controls(
            &mut state,
            memory,
            config,
            CmppsMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmpsdRegistersV1 {
        let controls = loaded
            .fixture
            .cmpsd_controls
            .expect("validated CMPSD controls");
        run_with_cmpsd_register_controls(
            &mut state,
            memory,
            config,
            CmpsdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmppdRegistersV1 {
        let controls = loaded
            .fixture
            .cmppd_controls
            .expect("validated CMPPD controls");
        run_with_cmppd_register_controls(
            &mut state,
            memory,
            config,
            CmppdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCmppsRegistersV1 {
        let controls = loaded
            .fixture
            .cmpps_controls
            .expect("validated CMPPS controls");
        run_with_cmpps_register_controls(
            &mut state,
            memory,
            config,
            CmppsControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComisdUcomisdRegistersV1 {
        let controls = loaded
            .fixture
            .comisd_ucomisd_controls
            .expect("validated COMISD/UCOMISD controls");
        run_with_comisd_ucomisd_register_controls(
            &mut state,
            memory,
            config,
            ComisdUcomisdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComisdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .comisd_memory_rax_controls
            .expect("validated COMISD m64 controls");
        run_with_comisd_memory_rax_controls(
            &mut state,
            memory,
            config,
            ComisdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComisdMemoryInvalidRaxV1 {
        let controls = loaded
            .fixture
            .comisd_memory_rax_invalid_controls
            .expect("validated invalid-only COMISD controls");
        run_with_comisd_memory_invalid_rax_controls(
            &mut state,
            memory,
            config,
            ComisdMemoryInvalidRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongUcomisdMemoryInvalidRaxV1 {
        let controls = loaded
            .fixture
            .ucomisd_memory_rax_invalid_controls
            .expect("validated invalid-only UCOMISD controls");
        run_with_ucomisd_memory_invalid_rax_controls(
            &mut state,
            memory,
            config,
            UcomisdMemoryInvalidRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongUcomisdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .ucomisd_memory_rax_controls
            .expect("validated UCOMISD m64 controls");
        run_with_ucomisd_memory_rax_controls(
            &mut state,
            memory,
            config,
            UcomisdMemoryRaxControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComissMemoryRaxV1 {
        let controls = loaded
            .fixture
            .comiss_memory_rax_controls
            .expect("validated COMISS m32 controls");
        run_with_comiss_memory_rax_controls(
            &mut state,
            memory,
            config,
            ComissMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongComissMemoryInvalidRaxV1 {
        let controls = loaded
            .fixture
            .comiss_memory_invalid_rax_controls
            .expect("validated invalid-only COMISS controls");
        run_with_comiss_memory_invalid_rax_controls(
            &mut state,
            memory,
            config,
            ComissMemoryInvalidRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongUcomissMemoryRaxV1 {
        let controls = loaded
            .fixture
            .ucomiss_memory_rax_controls
            .expect("validated UCOMISS m32 controls");
        run_with_ucomiss_memory_rax_controls(
            &mut state,
            memory,
            config,
            UcomissMemoryRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongUcomissMemoryInvalidRaxV1 {
        let controls = loaded
            .fixture
            .ucomiss_memory_invalid_rax_controls
            .expect("validated invalid-only UCOMISS controls");
        run_with_ucomiss_memory_invalid_rax_controls(
            &mut state,
            memory,
            config,
            UcomissMemoryInvalidRaxControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2sdRegistersV1 {
        let controls = loaded
            .fixture
            .cvtss2sd_controls
            .expect("validated CVTSS2SD controls");
        run_with_cvtss2sd_register_controls(
            &mut state,
            memory,
            config,
            Cvtss2sdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2ssRegistersV1 {
        let controls = loaded
            .fixture
            .cvtsd2ss_controls
            .expect("validated CVTSD2SS controls");
        run_with_cvtsd2ss_register_controls(
            &mut state,
            memory,
            config,
            Cvtsd2ssControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2ssMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtsd2ss_m64_controls
            .expect("validated CVTSD2SS m64 controls");
        run_with_cvtsd2ss_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsd2ssMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2psMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtpd2ps_m128_controls
            .expect("validated CVTPD2PS m128 controls");
        run_with_cvtpd2ps_memory_controls(
            &mut state,
            memory,
            config,
            Cvtpd2psMemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpi2pdMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtpi2pd_memory_controls
            .expect("validated CVTPI2PD memory controls");
        run_with_cvtpi2pd_memory_controls(
            &mut state,
            memory,
            config,
            Cvtpi2pdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpi2pdRegisterMaskedV1 {
        let controls = loaded
            .fixture
            .cvtpi2pd_register_controls
            .expect("validated CVTPI2PD register controls");
        run_with_cvtpi2pd_xmm0_mm1_controls(
            &mut state,
            memory,
            config,
            Cvtpi2pdControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpi2psMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtpi2ps_memory_controls
            .expect("validated CVTPI2PS memory controls");
        run_with_cvtpi2ps_memory_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpi2psRegisterMaskedV1 {
        let controls = loaded
            .fixture
            .cvtpi2ps_register_controls
            .expect("validated CVTPI2PS register controls");
        run_with_cvtpi2ps_xmm0_mm1_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttps2piRegisterMaskedV1 {
        let controls = loaded.fixture.cvtpi2ps_memory_controls.unwrap();
        run_with_cvttps2pi_mm0_xmm1_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttps2piMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttps2pi_memory_controls
            .expect("validated CVTTPS2PI memory controls");
        run_with_cvttps2pi_mm0_memory_rax_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2piMemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtps2pi_memory_controls
            .expect("validated CVTPS2PI memory controls");
        run_with_cvtps2pi_mm0_memory_rax_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtps2piRegisterMaskedV1 {
        let controls = loaded.fixture.cvtps2pi_register_controls.unwrap();
        run_with_cvtps2pi_mm0_xmm1_controls(
            &mut state,
            memory,
            config,
            Cvtpi2psControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2piRegisterMaskedV1 {
        let controls = loaded.fixture.cvtpd2pi_register_controls.unwrap();
        run_with_cvtpd2pi_mm0_xmm1_controls(
            &mut state,
            memory,
            config,
            Cvtpd2piControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttpd2piRegisterMaskedV1 {
        let controls = loaded.fixture.cvttpd2pi_register_controls.unwrap();
        run_with_cvttpd2pi_mm0_xmm1_controls(
            &mut state,
            memory,
            config,
            Cvtpd2piControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttpd2piMemoryRaxV1 {
        let controls = loaded.fixture.cvttpd2pi_memory_controls.unwrap();
        run_with_cvttpd2pi_mm0_memory_rax_controls(
            &mut state,
            memory,
            config,
            Cvtpd2piControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtpd2piMemoryRaxV1 {
        let controls = loaded.fixture.cvtpd2pi_memory_controls.unwrap();
        run_with_cvtpd2pi_mm0_memory_rax_controls(
            &mut state,
            memory,
            config,
            Cvtpd2piControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2sdMemory32RaxV1 {
        let controls = loaded
            .fixture
            .cvtsi2sd_r32_memory_controls
            .expect("validated CVTSI2SD m32 profile has explicit controls");
        run_with_cvtsi2sd_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsi2sdR32Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2ssMemory32RaxV1 {
        let controls = loaded
            .fixture
            .cvtsi2ss_r32_memory_controls
            .expect("validated CVTSI2SS m32 profile has explicit SSE controls");
        run_with_cvtsi2ss_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsi2ssR32MemoryControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2ssMemory64RaxV1 {
        let controls = loaded
            .fixture
            .cvtsi2ss_r64_memory_controls
            .expect("validated CVTSI2SS m64 profile has explicit SSE controls");
        run_with_cvtsi2ss_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsi2ssR64MemoryControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2sdMemory64RaxV1 {
        let controls = loaded
            .fixture
            .cvtsi2sd_r64_memory_controls
            .expect("validated CVTSI2SD m64 profile has explicit controls");
        run_with_cvtsi2sd_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsi2sdR64MemoryControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2sdR32ExactV1 {
        let controls = loaded
            .fixture
            .cvtsi2sd_r32_controls
            .expect("validated CVTSI2SD r32 profile has explicit controls");
        run_with_cvtsi2sd_r32_controls(
            &mut state,
            memory,
            config,
            Cvtsi2sdR32Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2sdR64ExactV1 {
        let controls = loaded
            .fixture
            .cvtsi2sd_r64_controls
            .expect("validated CVTSI2SD r64 profile has explicit controls");
        run_with_cvtsi2sd_r64_controls(
            &mut state,
            memory,
            config,
            Cvtsi2sdR64Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2sdRegistersV1 {
        let controls = loaded
            .fixture
            .cvtsi2sd_r32_controls
            .expect("validated CVTSI2SD register profile has explicit controls");
        run_with_cvtsi2sd_registers_controls(
            &mut state,
            memory,
            config,
            od_isa::execute::Cvtsi2sdRegistersControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsi2ssRegistersV1 {
        let controls = loaded
            .fixture
            .cvtsi2ss_controls
            .expect("validated CVTSI2SS controls");
        run_with_cvtsi2ss_registers_controls(
            &mut state,
            memory,
            config,
            Cvtsi2ssRegistersControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2siRegistersV1 {
        let controls = loaded
            .fixture
            .cvtss2si_controls
            .expect("validated CVTSS2SI controls");
        run_with_cvtss2si_registers_controls(
            &mut state,
            memory,
            config,
            Cvtss2siRegistersControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttss2siRegistersV1 {
        let controls = loaded
            .fixture
            .cvtss2si_controls
            .expect("validated CVTTSS2SI controls");
        run_with_cvttss2si_registers_controls(
            &mut state,
            memory,
            config,
            Cvttss2siRegistersControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2siR32MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtsd2si_r32_memory_controls
            .expect("validated CVTSD2SI m64 controls");
        run_with_cvtsd2si_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsd2siMemoryR32Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2siR32MemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvtsd2si_r32_memory_unmasked_controls
            .expect("validated unmasked CVTSD2SI controls");
        run_with_cvtsd2si_r32_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvtsd2siMemoryR32UnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2siR64MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtsd2si_r64_memory_controls
            .expect("validated CVTSD2SI m64-to-r64 controls");
        run_with_cvtsd2si_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvtsd2siMemoryR64Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttsd2siR32MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttsd2si_r32_memory_controls
            .expect("validated CVTTSD2SI m64 controls");
        run_with_cvttsd2si_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvttsd2siMemoryR32Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttsd2siR32MemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvttsd2si_r32_memory_unmasked_controls
            .expect("validated unmasked CVTTSD2SI controls");
        run_with_cvttsd2si_r32_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvttsd2siMemoryR32UnmaskedControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttsd2siR64MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttsd2si_r64_memory_controls
            .expect("validated CVTTSD2SI m64-to-r64 controls");
        run_with_cvttsd2si_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvttsd2siMemoryR64Controls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2siR32MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtss2si_r32_memory_controls
            .expect("validated CVTSS2SI m32 controls");
        run_with_cvtss2si_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvtss2siMemoryR32Controls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2siR32MemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvtss2si_r32_memory_unmasked_controls
            .expect("validated unmasked CVTSS2SI m32 controls");
        run_with_cvtss2si_r32_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvtss2siMemoryR32UnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtss2siR64MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvtss2si_r64_memory_controls
            .expect("validated CVTSS2SI m32-to-r64 controls");
        run_with_cvtss2si_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvtss2siMemoryR64Controls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttss2siR32MemoryUnmaskedRaxV1 {
        let controls = loaded
            .fixture
            .cvttss2si_r32_memory_unmasked_controls
            .expect("validated unmasked CVTTSS2SI m32 controls");
        run_with_cvttss2si_r32_memory_unmasked_controls(
            &mut state,
            memory,
            config,
            Cvttss2siMemoryR32UnmaskedControls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttss2siR32MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttss2si_r32_memory_controls
            .expect("validated CVTTSS2SI m32 controls");
        run_with_cvttss2si_r32_memory_controls(
            &mut state,
            memory,
            config,
            Cvttss2siMemoryR32Controls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttss2siR64MemoryRaxV1 {
        let controls = loaded
            .fixture
            .cvttss2si_r64_memory_controls
            .expect("validated CVTTSS2SI m32-to-r64 controls");
        run_with_cvttss2si_r64_memory_controls(
            &mut state,
            memory,
            config,
            Cvttss2siMemoryR64Controls {
                sse_available: controls.sse_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvtsd2siRegistersV1 {
        let controls = loaded
            .fixture
            .cvtsd2si_controls
            .expect("validated CVTSD2SI controls");
        run_with_cvtsd2si_registers_controls(
            &mut state,
            memory,
            config,
            Cvtsd2siRegistersControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else if loaded.fixture.profile == v2::Profile::LongCvttsd2siRegistersV1 {
        let controls = loaded
            .fixture
            .cvtsd2si_controls
            .expect("validated CVTTSD2SI controls");
        run_with_cvttsd2si_registers_controls(
            &mut state,
            memory,
            config,
            Cvtsd2siRegistersControls {
                sse2_available: controls.sse2_available,
                cr0_em: controls.cr0_em,
                cr0_ts: controls.cr0_ts,
                cr4_osfxsr: controls.cr4_osfxsr,
                cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
            },
            timeout,
        )
    } else {
        run(&mut state, memory, config, timeout)
    };
    let exception = match &execution.exit {
        RunExit::Fault(fault) => Some(od_testkit::result::ExceptionSnapshot {
            vector: fault.vector,
            error_code: fault.error_code.map_or_else(
                || unavailable("exception has no architectural error code"),
                |code| Observation::Available {
                    value: HexU64(u64::from(code)),
                },
            ),
            faulting_rip: HexU64(state.rip),
            fault_address: fault.linear_address.map_or_else(
                || unavailable("exception has no reported linear address"),
                |address| Observation::Available {
                    value: HexU64(address),
                },
            ),
        }),
        _ => None,
    };
    let mut outcome = match execution.exit {
        RunExit::StopAddress => v2::Outcome::StopAddress {},
        RunExit::Halted => v2::Outcome::Halted {},
        RunExit::InstructionBudgetExhausted => v2::Outcome::InstructionBudgetExhausted {},
        RunExit::RepIterationBudgetExhausted => v2::Outcome::RepIterationBudgetExhausted {},
        RunExit::StopRequested if timed_out => v2::Outcome::TimedOut {
            reason: "cooperative wall-time deadline reached at an instruction boundary".into(),
        },
        RunExit::StopRequested => v2::Outcome::StopRequested {},
        RunExit::Fault(_) => v2::Outcome::Exception {},
        RunExit::Unsupported { opcode } => v2::Outcome::Unsupported {
            reason: format!(
                "interpreter does not support opcode 0x{opcode:02x} at RIP 0x{:016x}",
                state.rip
            ),
        },
        RunExit::MemoryError(error) => v2::Outcome::HarnessError {
            reason: format!("fixture memory backend: {error:?}"),
        },
        // S6-20: a fixture state with a WaitForSipi/Shutdown activity executes nothing.
        RunExit::NotRunning => v2::Outcome::Unsupported {
            reason: format!(
                "vCPU activity is WaitForSipi or Shutdown at RIP 0x{:016x}: nothing executes",
                state.rip
            ),
        },
    };
    let snapshot = match v2::IntegerState::from_cpu_for(&state, loaded.fixture.profile) {
        Ok(state) => Observation::Available {
            value: v2::Snapshot {
                state,
                // The interpreter tracks architectural flag definedness as
                // instructions retire, including undefined outputs such as AF
                // after logical operations.
                rflags_defined: HexU64(
                    if matches!(
                        loaded.fixture.profile,
                        v2::Profile::LongCvttpd2piMemoryRaxV1
                            | v2::Profile::LongCvtpd2piMemoryRaxV1
                            | v2::Profile::LongCvttps2dqMemoryRaxV1
                            | v2::Profile::LongCvttps2dqMemoryUnmaskedRaxV1
                            | v2::Profile::LongCvtps2dqMemoryRaxV1
                            | v2::Profile::LongCvtps2dqMemoryUnmaskedRaxV1
                            | v2::Profile::LongCvttpd2dqMemoryRaxV1
                            | v2::Profile::LongCvtpd2dqMemoryRaxV1
                            | v2::Profile::LongCvtps2pdMemoryRaxV1
                            | v2::Profile::LongCvtss2sdMemoryRaxV1
                            | v2::Profile::LongCvtpd2psMemoryRaxV1
                            | v2::Profile::LongCvtsd2ssMemoryRaxV1
                            | v2::Profile::LongCvtsi2sdMemory64RaxV1
                            | v2::Profile::LongCvtsi2ssMemory64RaxV1
                    ) {
                        v2::INTEGER_FLAGS | (1 << 18)
                    } else {
                        execution.rflags_defined
                    },
                ),
                memory: memory.snapshot(),
                xorpd_prerequisites: loaded.fixture.xorpd_prerequisites,
                minss_invalid_controls: loaded.fixture.minss_invalid_controls,
                maxss_unmasked_controls: loaded.fixture.maxss_unmasked_controls,
                minsd_unmasked_controls: loaded.fixture.minsd_unmasked_controls,
                maxsd_unmasked_controls: loaded.fixture.maxsd_unmasked_controls,
                minpd_unmasked_controls: loaded.fixture.minpd_unmasked_controls,
                minps_unmasked_controls: loaded.fixture.minps_unmasked_controls,
                maxps_unmasked_controls: loaded.fixture.maxps_unmasked_controls,
                maxpd_unmasked_controls: loaded.fixture.maxpd_unmasked_controls,
                cvtdq2pd_controls: loaded.fixture.cvtdq2pd_controls,
                cvtdq2pd_memory_controls: loaded.fixture.cvtdq2pd_memory_controls,
                cvtdq2ps_controls: loaded.fixture.cvtdq2ps_controls,
                cvtdq2ps_memory_controls: loaded.fixture.cvtdq2ps_memory_controls,
                cvtdq2ps_m128_unmasked_controls: loaded.fixture.cvtdq2ps_m128_unmasked_controls,
                cvtps2dq_controls: loaded.fixture.cvtps2dq_controls,
                cvttps2dq_controls: loaded.fixture.cvttps2dq_controls,
                cvttps2dq_m128_controls: loaded.fixture.cvttps2dq_m128_controls,
                cvttps2dq_m128_unmasked_controls: loaded.fixture.cvttps2dq_m128_unmasked_controls,
                cvtps2dq_m128_controls: loaded.fixture.cvtps2dq_m128_controls,
                cvtps2dq_m128_unmasked_controls: loaded.fixture.cvtps2dq_m128_unmasked_controls,
                cvtpd2dq_controls: loaded.fixture.cvtpd2dq_controls,
                cvttpd2dq_controls: loaded.fixture.cvttpd2dq_controls,
                cvttpd2dq_m128_controls: loaded.fixture.cvttpd2dq_m128_controls,
                cvtpd2dq_m128_controls: loaded.fixture.cvtpd2dq_m128_controls,
                cvtpd2dq_m128_unmasked_controls: loaded.fixture.cvtpd2dq_m128_unmasked_controls,
                cvttpd2dq_m128_unmasked_controls: loaded.fixture.cvttpd2dq_m128_unmasked_controls,
                sqrtss_controls: loaded.fixture.sqrtss_controls,
                sqrtsd_controls: loaded.fixture.sqrtsd_controls,
                sqrtps_controls: loaded.fixture.sqrtps_controls,
                sqrtpd_controls: loaded.fixture.sqrtpd_controls,
                subpd_controls: loaded.fixture.subpd_controls,
                subpd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .subpd_memory_rax_unmasked_controls,
                mulpd_controls: loaded.fixture.mulpd_controls,
                mulpd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .mulpd_memory_rax_unmasked_controls,
                addpd_controls: loaded.fixture.addpd_controls,
                addpd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .addpd_memory_rax_unmasked_controls,
                cvtpd2ps_controls: loaded.fixture.cvtpd2ps_controls,
                addsd_controls: loaded.fixture.addsd_controls,
                addss_controls: loaded.fixture.addss_controls,
                addps_controls: loaded.fixture.addps_controls,
                divpd_controls: loaded.fixture.divpd_controls,
                divpd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .divpd_memory_rax_unmasked_controls,
                divsd_controls: loaded.fixture.divsd_controls,
                divps_controls: loaded.fixture.divps_controls,
                divps_memory_rax_unmasked_controls: loaded
                    .fixture
                    .divps_memory_rax_unmasked_controls,
                divss_controls: loaded.fixture.divss_controls,
                divss_memory_rax_unmasked_controls: loaded
                    .fixture
                    .divss_memory_rax_unmasked_controls,
                mulsd_controls: loaded.fixture.mulsd_controls,
                mulss_controls: loaded.fixture.mulss_controls,
                mulss_memory_rax_unmasked_controls: loaded
                    .fixture
                    .mulss_memory_rax_unmasked_controls,
                mulps_controls: loaded.fixture.mulps_controls,
                subps_controls: loaded.fixture.subps_controls,
                subsd_controls: loaded.fixture.subsd_controls,
                subsd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .subsd_memory_rax_unmasked_controls,
                mulsd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .mulsd_memory_rax_unmasked_controls,
                divsd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .divsd_memory_rax_unmasked_controls,
                subss_controls: loaded.fixture.subss_controls,
                cvtss2sd_controls: loaded.fixture.cvtss2sd_controls,
                cvtsd2ss_controls: loaded.fixture.cvtsd2ss_controls,
                cvtpi2pd_memory_controls: loaded.fixture.cvtpi2pd_memory_controls,
                cvtpi2pd_register_controls: loaded.fixture.cvtpi2pd_register_controls,
                cvtpi2ps_memory_controls: loaded.fixture.cvtpi2ps_memory_controls,
                cvtpi2ps_register_controls: loaded.fixture.cvtpi2ps_register_controls,
                cvttps2pi_memory_controls: loaded.fixture.cvttps2pi_memory_controls,
                cvtps2pi_memory_controls: loaded.fixture.cvtps2pi_memory_controls,
                cvtps2pi_register_controls: loaded.fixture.cvtps2pi_register_controls,
                cvtpd2pi_register_controls: loaded.fixture.cvtpd2pi_register_controls,
                cvttpd2pi_register_controls: loaded.fixture.cvttpd2pi_register_controls,
                cvttpd2pi_memory_controls: loaded.fixture.cvttpd2pi_memory_controls,
                cvtpd2pi_memory_controls: loaded.fixture.cvtpd2pi_memory_controls,
                cvtps2pd_controls: loaded.fixture.cvtps2pd_controls,
                cvtps2pd_m64_controls: loaded.fixture.cvtps2pd_m64_controls,
                cvtss2sd_m32_controls: loaded.fixture.cvtss2sd_m32_controls,
                cvtsd2ss_m64_controls: loaded.fixture.cvtsd2ss_m64_controls,
                cvtpd2ps_m128_controls: loaded.fixture.cvtpd2ps_m128_controls,
                comiss_ucomiss_controls: loaded.fixture.comiss_ucomiss_controls,
                cmpss_controls: loaded.fixture.cmpss_controls,
                cmpsd_controls: loaded.fixture.cmpsd_controls,
                cmppd_controls: loaded.fixture.cmppd_controls,
                cmpps_controls: loaded.fixture.cmpps_controls,
                comisd_ucomisd_controls: loaded.fixture.comisd_ucomisd_controls,
                comisd_memory_rax_controls: loaded.fixture.comisd_memory_rax_controls,
                comisd_memory_rax_invalid_controls: loaded
                    .fixture
                    .comisd_memory_rax_invalid_controls,
                ucomisd_memory_rax_controls: loaded.fixture.ucomisd_memory_rax_controls,
                ucomisd_memory_rax_invalid_controls: loaded
                    .fixture
                    .ucomisd_memory_rax_invalid_controls,
                comiss_memory_rax_controls: loaded.fixture.comiss_memory_rax_controls,
                comiss_memory_invalid_rax_controls: loaded
                    .fixture
                    .comiss_memory_invalid_rax_controls,
                ucomiss_memory_rax_controls: loaded.fixture.ucomiss_memory_rax_controls,
                ucomiss_memory_invalid_rax_controls: loaded
                    .fixture
                    .ucomiss_memory_invalid_rax_controls,
                cmpss_memory_rax_controls: loaded.fixture.cmpss_memory_rax_controls,
                cmpsd_memory_rax_controls: loaded.fixture.cmpsd_memory_rax_controls,
                cmppd_memory_rax_controls: loaded.fixture.cmppd_memory_rax_controls,
                cmpps_memory_rax_controls: loaded.fixture.cmpps_memory_rax_controls,
                minsd_memory_rax_controls: loaded.fixture.minsd_memory_rax_controls,
                maxss_memory_rax_controls: loaded.fixture.maxss_memory_rax_controls,
                maxss_memory_unmasked_rax_controls: loaded
                    .fixture
                    .maxss_memory_unmasked_rax_controls,
                minss_memory_rax_controls: loaded.fixture.minss_memory_rax_controls,
                minss_memory_unmasked_rax_controls: loaded
                    .fixture
                    .minss_memory_unmasked_rax_controls,
                addss_memory_rax_controls: loaded.fixture.addss_memory_rax_controls,
                addss_memory_rax_unmasked_controls: loaded
                    .fixture
                    .addss_memory_rax_unmasked_controls,
                subss_memory_rax_unmasked_controls: loaded
                    .fixture
                    .subss_memory_rax_unmasked_controls,
                addsd_memory_rax_controls: loaded.fixture.addsd_memory_rax_controls,
                addsd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .addsd_memory_rax_unmasked_controls,
                maxsd_memory_rax_controls: loaded.fixture.maxsd_memory_rax_controls,
                minpd_memory_rax_controls: loaded.fixture.minpd_memory_rax_controls,
                minps_memory_rax_controls: loaded.fixture.minps_memory_rax_controls,
                sqrtps_memory_rax_controls: loaded.fixture.sqrtps_memory_rax_controls,
                sqrtps_memory_rax_unmasked_controls: loaded
                    .fixture
                    .sqrtps_memory_rax_unmasked_controls,
                rcpps_memory_rax_controls: loaded.fixture.rcpps_memory_rax_controls,
                rcpss_memory_rax_controls: loaded.fixture.rcpss_memory_rax_controls,
                rsqrtps_memory_rax_controls: loaded.fixture.rsqrtps_memory_rax_controls,
                rsqrtss_memory_rax_controls: loaded.fixture.rsqrtss_memory_rax_controls,
                addps_memory_rax_controls: loaded.fixture.addps_memory_rax_controls,
                addps_memory_rax_unmasked_controls: loaded
                    .fixture
                    .addps_memory_rax_unmasked_controls,
                subps_memory_rax_unmasked_controls: loaded
                    .fixture
                    .subps_memory_rax_unmasked_controls,
                mulps_memory_rax_unmasked_controls: loaded
                    .fixture
                    .mulps_memory_rax_unmasked_controls,
                sqrtss_memory_rax_controls: loaded.fixture.sqrtss_memory_rax_controls,
                sqrtss_memory_rax_unmasked_controls: loaded
                    .fixture
                    .sqrtss_memory_rax_unmasked_controls,
                sqrtpd_memory_rax_controls: loaded.fixture.sqrtpd_memory_rax_controls,
                sqrtpd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .sqrtpd_memory_rax_unmasked_controls,
                sqrtsd_memory_rax_controls: loaded.fixture.sqrtsd_memory_rax_controls,
                sqrtsd_memory_rax_unmasked_controls: loaded
                    .fixture
                    .sqrtsd_memory_rax_unmasked_controls,
                maxpd_memory_rax_controls: loaded.fixture.maxpd_memory_rax_controls,
                maxps_memory_rax_controls: loaded.fixture.maxps_memory_rax_controls,
                cvtsi2sd_r32_controls: loaded.fixture.cvtsi2sd_r32_controls,
                cvtsi2sd_r32_memory_controls: loaded.fixture.cvtsi2sd_r32_memory_controls,
                cvtsi2ss_r32_memory_controls: loaded.fixture.cvtsi2ss_r32_memory_controls,
                cvtsi2ss_r64_memory_controls: loaded.fixture.cvtsi2ss_r64_memory_controls,
                cvtsi2sd_r64_controls: loaded.fixture.cvtsi2sd_r64_controls,
                cvtsi2sd_r64_memory_controls: loaded.fixture.cvtsi2sd_r64_memory_controls,
                cvtsi2ss_controls: loaded.fixture.cvtsi2ss_controls,
                cvtss2si_controls: loaded.fixture.cvtss2si_controls,
                cvtsd2si_controls: loaded.fixture.cvtsd2si_controls,
                cvtsd2si_r32_memory_controls: loaded.fixture.cvtsd2si_r32_memory_controls,
                cvtsd2si_r32_memory_unmasked_controls: loaded
                    .fixture
                    .cvtsd2si_r32_memory_unmasked_controls,
                cvttsd2si_r32_memory_unmasked_controls: loaded
                    .fixture
                    .cvttsd2si_r32_memory_unmasked_controls,
                cvttss2si_r32_memory_unmasked_controls: loaded
                    .fixture
                    .cvttss2si_r32_memory_unmasked_controls,
                cvtsd2si_r64_memory_controls: loaded.fixture.cvtsd2si_r64_memory_controls,
                cvttsd2si_r32_memory_controls: loaded.fixture.cvttsd2si_r32_memory_controls,
                cvttsd2si_r64_memory_controls: loaded.fixture.cvttsd2si_r64_memory_controls,
                cvtss2si_r32_memory_controls: loaded.fixture.cvtss2si_r32_memory_controls,
                cvtss2si_r32_memory_unmasked_controls: loaded
                    .fixture
                    .cvtss2si_r32_memory_unmasked_controls,
                cvtss2si_r64_memory_controls: loaded.fixture.cvtss2si_r64_memory_controls,
                cvttss2si_r32_memory_controls: loaded.fixture.cvttss2si_r32_memory_controls,
                cvttss2si_r64_memory_controls: loaded.fixture.cvttss2si_r64_memory_controls,
                fxsave64_cr0_controls: loaded.fixture.fxsave64_cr0_controls,
                fxrstor64_cr0_controls: loaded.fixture.fxrstor64_cr0_controls,
                rdtsc_source_calls,
                exception: Observation::Available { value: exception },
            },
        },
        Err(error) => {
            outcome = v2::Outcome::HarnessError {
                reason: format!("cannot export CPU state to fixture snapshot: {error}"),
            };
            unavailable("CPU state contains data outside the fixture snapshot schema")
        }
    };
    v2::RunResult {
        schema_version: v2::SCHEMA_VERSION,
        case_id: loaded.fixture.case_id.clone(),
        input_sha256: loaded.input_sha256.clone(),
        profile: loaded.fixture.profile,
        backend: Backend::Interpreter,
        outcome,
        instructions_executed: Observation::Available {
            value: HexU64(execution.instructions_executed),
        },
        snapshot,
        build: build_metadata(),
        machine: machine_metadata(),
    }
}

pub fn compare_results(args: &[String]) -> ExitCode {
    if args.iter().any(|argument| argument == "--linux-stage5") {
        return crate::linux_direct::series::compare_stage5_cli(args);
    }
    let Some(left_path) = args.first() else {
        return invalid_input(
            "usage: od-runner --compare-results RESULT_A.json RESULT_B.json --case CASE.json --json",
        );
    };
    let Some(right_path) = args.get(1) else {
        return invalid_input("--compare-results requires two result paths");
    };
    let mut case_path = None;
    let mut json = false;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--case" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return invalid_input("missing value for --case");
                };
                case_path = Some(value.as_str());
            }
            "--json" => json = true,
            value => return invalid_input(&format!("unexpected compare argument '{value}'")),
        }
        index += 1;
    }
    if !json {
        return invalid_input("--compare-results requires --json");
    }
    let Some(case_path) = case_path else {
        return invalid_input("--compare-results requires --case CASE.json");
    };

    let case_bytes = match fs::read(case_path) {
        Ok(bytes) => bytes,
        Err(error) => return invalid_input(&format!("could not read case: {error}")),
    };
    match fixture_schema_version(&case_bytes) {
        Ok(2) => return compare_results_v2(&case_bytes, left_path, right_path),
        Ok(1) => {}
        Ok(version) => return invalid_input(&format!("unsupported fixture schema {version}")),
        Err(error) => return invalid_input(&error),
    }
    let fixture = match Fixture::from_json(&case_bytes) {
        Ok(fixture) => fixture,
        Err(error) => return invalid_input(&format!("invalid case: {error}")),
    };
    let left = match read_result(left_path) {
        Ok(result) => result,
        Err(error) => return invalid_input(&format!("invalid left result: {error}")),
    };
    let right = match read_result(right_path) {
        Ok(result) => result,
        Err(error) => return invalid_input(&format!("invalid right result: {error}")),
    };
    let report = match compare_result_values(&fixture, &left, &right) {
        Ok(report) => report,
        Err(CompareError::Incomplete {
            status: CompletionStatus::Unsupported,
            ..
        }) => {
            eprintln!("comparison unsupported: one result has unsupported status");
            return ExitCode::from(EXIT_UNSUPPORTED);
        }
        Err(CompareError::Incomplete { status, .. }) => {
            eprintln!("harness failure: result cannot be compared because it ended as {status:?}");
            return ExitCode::from(EXIT_HARNESS_FAILURE);
        }
        Err(error) => return invalid_input(&format!("results are not comparable: {error:?}")),
    };
    let mismatch = !report.matches();
    emit_report(report, if mismatch { EXIT_MISMATCH } else { 0 })
}

fn read_result(path: &str) -> Result<RunResult, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    RunResult::from_json(&bytes).map_err(|error| error.to_string())
}

fn compare_results_v2(case: &[u8], left_path: &str, right_path: &str) -> ExitCode {
    use od_testkit::v2;
    let loaded = match v2::Fixture::from_json(case) {
        Ok(value) => value,
        Err(error) => return invalid_input(&error.to_string()),
    };
    let read = |path| -> Result<v2::RunResult, String> {
        let raw = fs::read(path).map_err(|e| e.to_string())?;
        v2::RunResult::from_json(&raw).map_err(|e| e.to_string())
    };
    let (left, right) = match (read(left_path), read(right_path)) {
        (Ok(left), Ok(right)) => (left, right),
        (Err(error), _) | (_, Err(error)) => return invalid_input(&error),
    };
    for result in [&left, &right] {
        if let Err(error) = result.validate_for(&loaded) {
            return invalid_input(&error.to_string());
        }
    }
    for result in [&left, &right] {
        match result.outcome {
            v2::Outcome::Unsupported { .. } => return ExitCode::from(EXIT_UNSUPPORTED),
            v2::Outcome::TimedOut { .. }
            | v2::Outcome::Signaled { .. }
            | v2::Outcome::HarnessError { .. } => return ExitCode::from(EXIT_HARNESS_FAILURE),
            _ => {}
        }
    }
    let differences = match v2::compare(&loaded, &left, &right) {
        Ok(value) => value,
        Err(error) => return invalid_input(&error.to_string()),
    };
    println!(
        "{}",
        serde_json::json!({"schema_version":2,"case_id":loaded.fixture.case_id,"input_sha256":loaded.input_sha256,"matches":differences.is_empty(),"differences":differences})
    );
    ExitCode::from(if differences.is_empty() {
        0
    } else {
        EXIT_MISMATCH
    })
}

enum ExecutionFailure {
    InvalidInput(String),
    Unsupported(String),
    Harness(String),
}

fn interpreter_failure(error: od_isa::DecodeErrorOrExecute) -> ExecutionFailure {
    let reason = format!("interpreter: {error:?}");
    if matches!(
        error,
        od_isa::DecodeErrorOrExecute::Execute(od_isa::ExecuteError::UnexpectedCoreExit { .. })
    ) {
        ExecutionFailure::Harness(reason)
    } else {
        ExecutionFailure::Unsupported(reason)
    }
}

fn execute_fixture(
    loaded: &LoadedFixture,
    backend: Backend,
) -> Result<RunResult, ExecutionFailure> {
    let fixture = &loaded.fixture;
    let code = fixture
        .program
        .bytes()
        .map_err(|error| ExecutionFailure::InvalidInput(error.to_string()))?;
    let mut state = initial_state(fixture).map_err(ExecutionFailure::InvalidInput)?;
    let execution = match backend {
        Backend::Interpreter => {
            interpret(&code, &mut state, fixture.instruction_budget).map_err(interpreter_failure)?
        }
        Backend::Jit => {
            od_isa::decode(&code).map_err(|error| {
                ExecutionFailure::Unsupported(format!("JIT cannot decode fixture: {error:?}"))
            })?;
            execute_jit(&code, &mut state, fixture.instruction_budget)?
        }
        Backend::JitIrBlock => execute_jit_ir_block(&code, &mut state, fixture.instruction_budget)?,
        Backend::JitIrDispatch => {
            execute_jit_ir_dispatch(&code, &mut state, fixture.instruction_budget)?
        }
        Backend::NativeX86 => {
            return Err(ExecutionFailure::Unsupported(
                "native x86 execution is implemented in a later stage".to_string(),
            ));
        }
    };
    Ok(completed_result(loaded, backend, execution))
}

fn initial_state(fixture: &od_testkit::case::Fixture) -> Result<CpuState, String> {
    let initial = &fixture.initial_state;
    let rip = usize::try_from(initial.rip.get())
        .map_err(|_| "fixture RIP does not fit host usize".to_string())?;
    Ok(CpuState {
        gpr: [
            initial.rax.get(),
            initial.rcx.get(),
            initial.rdx.get(),
            initial.rbx.get(),
        ],
        rip,
        rflags: initial.rflags.get(),
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn execute_jit(
    code: &[u8],
    state: &mut CpuState,
    budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    super::execute_legacy_jit(code, state, budget).map_err(ExecutionFailure::Harness)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn execute_jit_ir_block(
    code: &[u8],
    state: &mut CpuState,
    budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    use od_jit::block_compile::{BlockCompileOutcome, compile_block};

    // Keep fixture-v1's static decoder admission compatible with the existing
    // interpreter/JIT path. The bounded builder below still decodes only from
    // the selected entry and stops at its first branch/limit.
    let decoded = od_isa::decode(code).map_err(|error| {
        ExecutionFailure::Unsupported(format!("JIT block cannot decode fixture: {error:?}"))
    })?;
    if state.rip != code.len()
        && !decoded
            .iter()
            .any(|instruction| instruction.offset == state.rip)
    {
        return Err(ExecutionFailure::Unsupported(format!(
            "initial RIP 0x{:x} is not a fixture-v1 instruction boundary",
            state.rip
        )));
    }
    let entry_rip = u64::try_from(state.rip)
        .map_err(|_| ExecutionFailure::InvalidInput("fixture RIP exceeds u64".into()))?;
    let code = od_jit::block::CodeView::new(0, code)
        .map_err(|error| ExecutionFailure::Harness(format!("invalid code view: {error:?}")))?;
    let compiled = compile_block(code, entry_rip).map_err(|error| {
        ExecutionFailure::Harness(format!("block compilation failed: {error:?}"))
    })?;
    let compiled = match compiled {
        BlockCompileOutcome::Compiled(compiled) => compiled,
        BlockCompileOutcome::NoNativePrefix { rip, reason, .. } => {
            return Err(ExecutionFailure::Unsupported(format!(
                "no native block prefix at RIP 0x{rip:016x}: {reason:?}"
            )));
        }
    };

    let published = od_host::PublishedCode::publish_block(compiled.emitted()).map_err(|error| {
        ExecutionFailure::Harness(format!("block publication failed: {error:?}"))
    })?;
    let mut architectural = od_isa::LongModeState::default();
    architectural.gpr[..4].copy_from_slice(&state.gpr);
    architectural.rip = entry_rip;
    architectural.rflags = state.rflags;
    let stop_requested = std::sync::atomic::AtomicU8::new(0);
    let result = published
        .execute_block(
            &mut architectural,
            budget,
            Some(compiled.code_end()),
            &stop_requested,
        )
        .map_err(|error| ExecutionFailure::Harness(format!("block execution failed: {error:?}")))?;

    let retired = result.retired_instructions;
    if retired > budget
        || retired > u64::from(compiled.emitted().pc_map().instruction_count())
        || result.remaining_budget != budget - retired
    {
        return Err(ExecutionFailure::Harness(format!(
            "malformed block counters: budget={budget} remaining={} retired={retired}",
            result.remaining_budget
        )));
    }
    let reason = match result.exit {
        od_jit::runtime::RuntimeExitTag::BlockComplete
            if architectural.rip == compiled.code_end() =>
        {
            od_isa::ExitReason::ReachedCodeEnd
        }
        od_jit::runtime::RuntimeExitTag::BlockComplete if result.remaining_budget == 0 => {
            od_isa::ExitReason::InstructionBudgetExhausted
        }
        od_jit::runtime::RuntimeExitTag::BlockComplete => {
            return Err(ExecutionFailure::Unsupported(format!(
                "block ended at RIP 0x{:016x}; another block is required",
                architectural.rip
            )));
        }
        od_jit::runtime::RuntimeExitTag::BudgetExhausted if result.remaining_budget == 0 => {
            od_isa::ExitReason::InstructionBudgetExhausted
        }
        od_jit::runtime::RuntimeExitTag::StopAddress
            if architectural.rip == compiled.code_end() =>
        {
            od_isa::ExitReason::ReachedCodeEnd
        }
        od_jit::runtime::RuntimeExitTag::Unsupported
        | od_jit::runtime::RuntimeExitTag::NeedInterpreter => {
            return Err(ExecutionFailure::Unsupported(format!(
                "block requires unsupported lowering or another execution step at RIP 0x{:016x}",
                architectural.rip
            )));
        }
        exit => {
            return Err(ExecutionFailure::Harness(format!(
                "unexpected block exit {exit:?} with remaining budget {}",
                result.remaining_budget
            )));
        }
    };
    let rip = usize::try_from(architectural.rip).map_err(|_| {
        ExecutionFailure::Harness("committed guest RIP does not fit host usize".into())
    })?;
    Ok(ExecutionResult {
        state: CpuState {
            gpr: architectural.gpr[..4]
                .try_into()
                .expect("fixed four-register S0-09 projection"),
            rip,
            rflags: architectural.rflags,
        },
        reason,
        instructions_executed: retired,
    })
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn execute_jit_ir_block(
    _code: &[u8],
    _state: &mut CpuState,
    _budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    Err(ExecutionFailure::Unsupported(
        "ARM64 JIT block execution requires an aarch64 macOS host".to_string(),
    ))
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn execute_jit_ir_dispatch(
    bytes: &[u8],
    state: &mut CpuState,
    budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    use od_jit::block::{AdmittedInstructionBoundaries, CodeView};
    use od_jit::dispatch::{DispatchError, DispatchExit};

    let code = CodeView::new(0, bytes)
        .map_err(|error| ExecutionFailure::Harness(format!("invalid code view: {error:?}")))?;
    let decoded = od_isa::decode(bytes).map_err(|error| {
        ExecutionFailure::Unsupported(format!("JIT dispatch cannot decode fixture: {error:?}"))
    })?;
    let admission =
        AdmittedInstructionBoundaries::from_fixture_decode(code, &decoded).map_err(|error| {
            ExecutionFailure::Unsupported(format!(
                "invalid fixture-v1 decoder admission: {error:?}"
            ))
        })?;
    let entry_rip = u64::try_from(state.rip)
        .map_err(|_| ExecutionFailure::InvalidInput("fixture RIP exceeds u64".into()))?;
    if entry_rip != code.code_end()
        && !decoded
            .iter()
            .any(|instruction| u64::try_from(instruction.offset).ok() == Some(entry_rip))
    {
        return Err(ExecutionFailure::Unsupported(format!(
            "initial RIP 0x{entry_rip:016x} is not a fixture-v1 instruction boundary"
        )));
    }

    let mut architectural = od_isa::LongModeState::default();
    architectural.gpr[..4].copy_from_slice(&state.gpr);
    architectural.rip = entry_rip;
    architectural.rflags = state.rflags;
    let mut executor = od_host::PublishedBlockExecutor;
    let result = od_jit::dispatch::run(code, &admission, &mut architectural, budget, &mut executor)
        .map_err(|error| match error {
            DispatchError::NoNativePrefix { rip } => {
                ExecutionFailure::Unsupported(format!("no native block prefix at RIP 0x{rip:016x}"))
            }
            DispatchError::EntryNotAdmitted { rip } => ExecutionFailure::Unsupported(format!(
                "dispatch RIP 0x{rip:016x} is not an admitted fixture boundary"
            )),
            DispatchError::UnadmittedDispatchRip { rip } => ExecutionFailure::Harness(format!(
                "runtime selected unadmitted dispatch RIP 0x{rip:016x}"
            )),
            DispatchError::Compile(error) => {
                ExecutionFailure::Harness(format!("dispatch block compilation failed: {error:?}"))
            }
            DispatchError::Executor(error) => ExecutionFailure::Harness(format!(
                "dispatch block publication/execution failed: {error:?}"
            )),
            other => ExecutionFailure::Harness(format!("dispatch contract failure: {other:?}")),
        })?;

    let reason = match result.exit {
        DispatchExit::CodeEnd => od_isa::ExitReason::ReachedCodeEnd,
        DispatchExit::BudgetExhausted => od_isa::ExitReason::InstructionBudgetExhausted,
        DispatchExit::EventPending => {
            return Err(ExecutionFailure::Harness(format!(
                "unexpected cooperative event at RIP 0x{:016x}",
                architectural.rip
            )));
        }
        DispatchExit::Runtime(od_jit::runtime::RuntimeExitTag::Unsupported)
        | DispatchExit::Runtime(od_jit::runtime::RuntimeExitTag::NeedInterpreter) => {
            return Err(ExecutionFailure::Unsupported(format!(
                "dispatch stopped at unsupported RIP 0x{:016x}",
                architectural.rip
            )));
        }
        DispatchExit::Runtime(exit) => {
            return Err(ExecutionFailure::Harness(format!(
                "unexpected dispatch runtime exit {exit:?} at RIP 0x{:016x}",
                architectural.rip
            )));
        }
    };
    let rip = usize::try_from(architectural.rip).map_err(|_| {
        ExecutionFailure::Harness("committed guest RIP does not fit host usize".into())
    })?;
    Ok(ExecutionResult {
        state: CpuState {
            gpr: architectural.gpr[..4]
                .try_into()
                .expect("fixed four-register S0-09 projection"),
            rip,
            rflags: architectural.rflags,
        },
        reason,
        instructions_executed: result.retired_instructions,
    })
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn execute_jit_ir_dispatch(
    _bytes: &[u8],
    _state: &mut CpuState,
    _budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    Err(ExecutionFailure::Unsupported(
        "ARM64 JIT dispatcher requires an aarch64 macOS host".to_string(),
    ))
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn execute_jit(
    _code: &[u8],
    _state: &mut CpuState,
    _budget: u64,
) -> Result<ExecutionResult, ExecutionFailure> {
    Err(ExecutionFailure::Unsupported(
        "ARM64 JIT execution requires an aarch64 macOS host".to_string(),
    ))
}

fn completed_result(
    loaded: &LoadedFixture,
    backend: Backend,
    execution: ExecutionResult,
) -> RunResult {
    let state = execution.state;
    RunResult {
        schema_version: RESULT_SCHEMA_VERSION,
        case_id: loaded.fixture.case_id.clone(),
        input_sha256: loaded.input_sha256.clone(),
        profile: loaded.fixture.profile,
        backend,
        status: CompletionStatus::Completed,
        expected_exit: loaded.fixture.expected_exit,
        exit_reason: Observation::Available {
            value: match execution.reason {
                od_isa::ExitReason::ReachedCodeEnd => ExitReason::ReachedCodeEnd,
                od_isa::ExitReason::InstructionBudgetExhausted => {
                    ExitReason::InstructionBudgetExhausted
                }
                od_isa::ExitReason::StopRequested => ExitReason::StopRequested,
            },
        },
        instructions_executed: Observation::Available {
            value: HexU64(execution.instructions_executed),
        },
        snapshot: CpuSnapshot {
            gpr: Observation::Available {
                value: GprSnapshot {
                    rax: HexU64(state.gpr[0]),
                    rcx: HexU64(state.gpr[1]),
                    rdx: HexU64(state.gpr[2]),
                    rbx: HexU64(state.gpr[3]),
                },
            },
            rip: Observation::Available {
                value: HexU64(state.rip as u64),
            },
            rflags: Observation::Available {
                value: HexU64(state.rflags),
            },
            memory: unavailable("S0-09 register-only profile does not capture memory"),
            exception: unavailable("S0-09 profile does not capture exceptions"),
        },
        build: build_metadata(),
        machine: machine_metadata(),
    }
}

fn unsupported_result(loaded: &LoadedFixture, backend: Backend, reason: String) -> RunResult {
    unavailable_result(loaded, backend, CompletionStatus::Unsupported, reason)
}

fn invalid_fixture_result(loaded: &LoadedFixture, backend: Backend, reason: String) -> RunResult {
    unavailable_result(loaded, backend, CompletionStatus::InvalidInput, reason)
}

fn unavailable_result(
    loaded: &LoadedFixture,
    backend: Backend,
    status: CompletionStatus,
    reason: String,
) -> RunResult {
    RunResult {
        schema_version: RESULT_SCHEMA_VERSION,
        case_id: loaded.fixture.case_id.clone(),
        input_sha256: loaded.input_sha256.clone(),
        profile: loaded.fixture.profile,
        backend,
        status,
        expected_exit: loaded.fixture.expected_exit,
        exit_reason: unavailable(&reason),
        instructions_executed: unavailable(&reason),
        snapshot: CpuSnapshot {
            gpr: unavailable(&reason),
            rip: unavailable(&reason),
            rflags: unavailable(&reason),
            memory: unavailable(&reason),
            exception: unavailable(&reason),
        },
        build: build_metadata(),
        machine: machine_metadata(),
    }
}

fn unavailable<T>(reason: &str) -> Observation<T> {
    Observation::Unavailable {
        reason: reason.to_string(),
    }
}

fn build_metadata() -> BuildMetadata {
    BuildMetadata {
        revision: option_env!("OPEN_DESKTOP_GIT_REVISION")
            .unwrap_or("unavailable")
            .to_string(),
        target: build_target(),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
        .to_string(),
        compiler: option_env!("RUSTC_VERSION")
            .unwrap_or("rustc version unavailable at build time")
            .to_string(),
    }
}

fn build_target() -> String {
    let arch = std::env::consts::ARCH;
    match (arch, std::env::consts::OS) {
        ("aarch64", "macos") => "aarch64-apple-darwin".to_string(),
        ("x86_64", "macos") => "x86_64-apple-darwin".to_string(),
        ("x86_64", "linux") => "x86_64-unknown-linux-gnu".to_string(),
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu".to_string(),
        _ => format!("{arch}-unknown-{}", std::env::consts::OS),
    }
}

fn machine_metadata() -> MachineMetadata {
    MachineMetadata {
        host_os: std::env::consts::OS.to_string(),
        host_arch: std::env::consts::ARCH.to_string(),
        cpu_model: None,
        kernel: None,
        page_size: None,
    }
}

fn emit_result(result: RunResult, code: u8) -> ExitCode {
    match result.to_json() {
        Ok(json) => match write_json(&json) {
            Ok(()) => ExitCode::from(code),
            Err(error) => {
                eprintln!("harness failure: could not write JSON result: {error}");
                ExitCode::from(EXIT_HARNESS_FAILURE)
            }
        },
        Err(error) => {
            eprintln!("harness failure: could not serialize result: {error}");
            ExitCode::from(EXIT_HARNESS_FAILURE)
        }
    }
}

fn emit_report(report: ComparisonReport, code: u8) -> ExitCode {
    match serde_json::to_vec(&report) {
        Ok(json) => match write_json(&json) {
            Ok(()) => ExitCode::from(code),
            Err(error) => {
                eprintln!("harness failure: could not write JSON report: {error}");
                ExitCode::from(EXIT_HARNESS_FAILURE)
            }
        },
        Err(error) => {
            eprintln!("harness failure: could not serialize comparison: {error}");
            ExitCode::from(EXIT_HARNESS_FAILURE)
        }
    }
}

fn write_json(json: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(json)?;
    stdout.write_all(b"\n")
}

fn invalid_input(message: &str) -> ExitCode {
    eprintln!("invalid input: {message}");
    ExitCode::from(EXIT_INVALID_INPUT)
}

#[cfg(test)]
mod comiss_invalid_memory_profile_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::Observation;
    use od_testkit::v2::{ExpectedExit, Fixture, Outcome};

    const CASE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_38u_comiss_qnan_masked.case.json");

    fn loaded_case() -> od_testkit::v2::LoadedFixture {
        Fixture::from_json(CASE).expect("literal invalid-only COMISS fixture validates")
    }

    #[test]
    fn generated_nan_control_sticky_and_operand_side_matrix_matches_integer_oracle() {
        for signaling in [false, true] {
            let nan = if signaling { "4523817f" } else { "4523c17f" };
            for nan_in_xmm0 in [false, true] {
                for im_masked in [false, true] {
                    for osxmmexcpt in [false, true] {
                        for sticky in 0u32..64 {
                            let mut loaded = loaded_case();
                            let fixture = &mut loaded.fixture;
                            let controls =
                                fixture.comiss_memory_invalid_rax_controls.as_mut().unwrap();
                            controls.cr4_osxmmexcpt = osxmmexcpt;
                            fixture.expected_exit = if im_masked {
                                ExpectedExit::StopAddress
                            } else {
                                ExpectedExit::Exception
                            };
                            let sse = fixture.initial_state.sse.as_mut().unwrap();
                            let mut xmm0 = decode_hex_bytes(&sse.xmm[0]).unwrap();
                            let lhs = if nan_in_xmm0 {
                                decode_hex_bytes(nan).unwrap()
                            } else {
                                decode_hex_bytes("0000803f").unwrap()
                            };
                            xmm0[..4].copy_from_slice(&lhs);
                            sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                            sse.mxcsr =
                                HexU64(u64::from(0x1f00 | u32::from(im_masked) * 0x80 | sticky));
                            let data = fixture
                                .memory
                                .iter_mut()
                                .find(|r| r.region_id == "data")
                                .unwrap();
                            data.initial_bytes_hex =
                                if nan_in_xmm0 { "0000803f" } else { nan }.into();

                            let mut memory = FlatMemory::from_fixture(fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result
                                .validate_for(&loaded)
                                .expect("generated case agrees with independent oracle");
                            assert_eq!(
                                matches!(result.outcome, Outcome::StopAddress {}),
                                im_masked
                            );
                            assert_eq!(matches!(result.outcome, Outcome::Exception {}), !im_masked);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exact_form_gates_ac_and_canonical_span_have_contract_priority() {
        for (sse, em, osfxsr, ts, vector) in [
            (false, false, true, false, 6),
            (true, true, true, false, 6),
            (true, false, false, false, 6),
            (true, false, true, true, 7),
        ] {
            let mut loaded = loaded_case();
            loaded.fixture.expected_exit = ExpectedExit::Exception;
            let controls = loaded
                .fixture
                .comiss_memory_invalid_rax_controls
                .as_mut()
                .unwrap();
            controls.sse_available = sse;
            controls.cr0_em = em;
            controls.cr4_osfxsr = osfxsr;
            controls.cr0_ts = ts;
            loaded.fixture.initial_state.rflags =
                HexU64(loaded.fixture.initial_state.rflags.get() | (1 << 18));
            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result.validate_for(&loaded).unwrap();
            let Observation::Available { value: snapshot } = result.snapshot else {
                panic!("fault snapshot available")
            };
            let Observation::Available {
                value: Some(exception),
            } = snapshot.exception
            else {
                panic!("exception available")
            };
            assert_eq!(exception.vector, vector);
        }

        let mut ac = loaded_case();
        ac.fixture.expected_exit = ExpectedExit::Unsupported;
        ac.fixture.initial_state.rflags = HexU64(ac.fixture.initial_state.rflags.get() | (1 << 18));
        let mut memory = FlatMemory::from_fixture(&ac.fixture).unwrap();
        let result = execute_fixture_v2(&ac, &mut memory);
        result.validate_for(&ac).unwrap();
        assert!(matches!(result.outcome, Outcome::Unsupported { .. }));

        let mut span = loaded_case();
        span.fixture.expected_exit = ExpectedExit::Exception;
        span.fixture.initial_state.gpr[0] = HexU64(0x0000_8000_0000_0000);
        span.fixture
            .memory
            .iter_mut()
            .find(|r| r.region_id == "data")
            .unwrap()
            .guest_address = HexU64(0x0000_8000_0000_0000);
        let mut memory = FlatMemory::from_fixture(&span.fixture).unwrap();
        let result = execute_fixture_v2(&span, &mut memory);
        result.validate_for(&span).unwrap();
        let Observation::Available { value: snapshot } = result.snapshot else {
            panic!("fault snapshot available")
        };
        let Observation::Available {
            value: Some(exception),
        } = snapshot.exception
        else {
            panic!("exception available")
        };
        assert_eq!(exception.vector, 13);

        let mut json: serde_json::Value = serde_json::from_slice(CASE).unwrap();
        json["memory"][0]["initial_bytes_hex"] = serde_json::Value::String("660f2f00".into());
        json["memory"][0]["length"] = serde_json::Value::from(4);
        assert!(Fixture::from_json(&serde_json::to_vec(&json).unwrap()).is_err());
    }

    #[test]
    fn generated_finite_infinity_and_zero_orderings_use_raw_bits() {
        for (lhs, rhs) in [
            (0x0000_0000u32, 0x8000_0000u32),
            (0x3f80_0000, 0x7f80_0000),
            (0x7f80_0000, 0x3f80_0000),
            (0xff80_0000, 0x7f80_0000),
        ] {
            let mut loaded = loaded_case();
            let fixture = &mut loaded.fixture;
            fixture.expected_exit = ExpectedExit::StopAddress;
            let sse = fixture.initial_state.sse.as_mut().unwrap();
            let mut xmm0 = decode_hex_bytes(&sse.xmm[0]).unwrap();
            xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
            sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
            let data = fixture
                .memory
                .iter_mut()
                .find(|r| r.region_id == "data")
                .unwrap();
            data.initial_bytes_hex = rhs
                .to_le_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let mut memory = FlatMemory::from_fixture(fixture).unwrap();
            execute_fixture_v2(&loaded, &mut memory)
                .validate_for(&loaded)
                .unwrap();
        }
    }

    #[test]
    fn ac_refusal_precedes_unmasked_ie_and_result_controls_are_tamper_evident() {
        let mut loaded = loaded_case();
        loaded.fixture.expected_exit = ExpectedExit::Unsupported;
        loaded.fixture.initial_state.rflags =
            HexU64(loaded.fixture.initial_state.rflags.get() | (1 << 18));
        loaded.fixture.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(0x1f20);
        loaded
            .fixture
            .comiss_memory_invalid_rax_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = true;
        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result
            .validate_for(&loaded)
            .expect("AC refusal suppresses unmasked IE delivery");
        assert!(matches!(result.outcome, Outcome::Unsupported { .. }));

        let completed_fixture = loaded_case();
        let mut completed_memory = FlatMemory::from_fixture(&completed_fixture.fixture).unwrap();
        let completed = execute_fixture_v2(&completed_fixture, &mut completed_memory);
        for backend in [
            od_testkit::result::Backend::Jit,
            od_testkit::result::Backend::NativeX86,
        ] {
            let mut forged = completed.clone();
            forged.backend = backend;
            assert!(forged.validate_for(&completed_fixture).is_err());
        }

        let mut tampered = result.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot available")
        };
        snapshot
            .comiss_memory_invalid_rax_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = false;
        assert!(tampered.validate_for(&loaded).is_err());

        let mut json: serde_json::Value = serde_json::from_slice(CASE).unwrap();
        json["comiss_memory_invalid_rax_controls"]["unexpected"] = serde_json::Value::Bool(true);
        assert!(Fixture::from_json(&serde_json::to_vec(&json).unwrap()).is_err());
    }
}

#[cfg(test)]
mod mulss_memory_profile_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture, Outcome};

    const CASE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_37dm_mulss_m32_memory_rax.case.json");

    fn execute_and_check_before_oracle(fixture: Fixture) {
        let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        assert_eq!(result.backend, Backend::Interpreter);
        assert!(matches!(result.outcome, Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let snapshot = match &result.snapshot {
            Observation::Available { value } => value,
            other => panic!("expected available MULSS m32 snapshot, got {other:?}"),
        };
        assert_eq!(snapshot.state.rip, loaded.fixture.stop_rip.unwrap());
        assert_eq!(
            snapshot.memory[1].bytes_hex,
            loaded.fixture.memory[1].initial_bytes_hex
        );
        result.validate_for(&loaded).unwrap();
    }

    #[test]
    fn memory_rhs_independent_oracle_covers_rc_sticky_and_binary32_boundaries() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        let pairs: [(u32, u32); 25] = [
            (0x3f80_0001, 0x3fc0_0000), // normal, halfway-sensitive
            (0xbf80_0001, 0x3fc0_0000), // negative lhs
            (0x3f80_0001, 0xbfc0_0000), // negative rhs
            (0x0000_0000, 0x3f80_0000), // positive zero
            (0x8000_0000, 0x3f80_0000), // negative zero
            (0x0000_0001, 0x3f80_0000), // subnormal lhs
            (0x3f80_0000, 0x0000_0001), // subnormal rhs
            (0x7f80_0000, 0x3f80_0000), // positive infinity
            (0xff80_0000, 0xbf80_0000), // signed infinities
            (0x7fc1_2345, 0x3f80_0000), // quiet NaN lhs
            (0x3f80_0000, 0xffc1_2345), // quiet NaN memory rhs
            (0x7f80_0001, 0x3f80_0000), // signaling NaN lhs
            (0x3f80_0000, 0xff80_0001), // signaling NaN memory rhs
            (0x7fc1_2345, 0xffc5_4321), // quiet NaNs in both operands
            (0x7f80_0001, 0xffc5_4321), // signaling lhs and quiet memory NaN
            (0xffc1_2345, 0x7f80_4321), // quiet lhs, signaling memory NaN
            (0x7fc1_2345, 0x0000_0001), // quiet NaN with subnormal memory RHS
            (0x0000_0001, 0xffc5_4321), // subnormal lhs with quiet memory NaN
            (0x7f80_0001, 0x0000_0001), // signaling NaN with subnormal memory RHS
            (0x0000_0000, 0x7f80_0000), // zero × infinity
            (0x3f80_0000, 0x3380_0000), // exact halfway neighborhood
            (0x7f7f_ffff, 0x4000_0000), // overflow boundary
            (0x0080_0000, 0x3f7f_ffff), // WPR lower boundary
            (0x0080_0001, 0x3f7f_fffe), // adjacent WPR boundary
            (0x8080_0001, 0xbf7f_fffe), // signed WPR boundary
        ];
        for (pair_index, &(lhs, rhs)) in pairs.iter().enumerate() {
            for rc in 0u32..4 {
                for sticky in 0u32..64 {
                    let mut fixture = base.clone();
                    fixture.case_id = format!("s2_37dm_matrix_p{pair_index}_rc{rc}_s{sticky:02x}");
                    fixture.initial_state.sse.as_mut().unwrap().xmm[0].replace_range(
                        0..8,
                        &lhs.to_le_bytes()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>(),
                    );
                    fixture.memory[1].initial_bytes_hex = rhs
                        .to_le_bytes()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                        HexU64(u64::from(0x1f80 | (rc << 13) | sticky));
                    fixture.expected_exit = ExpectedExit::StopAddress;
                    execute_and_check_before_oracle(fixture);
                }
            }
        }
    }
}

#[cfg(test)]
mod divss_memory_profile_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{Fixture, Outcome};

    const CASE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_37do_divss_m32_memory_rax.case.json");

    #[test]
    fn memory_divide_result_tampering_and_backend_denial_fail_closed() {
        let loaded = Fixture::from_json(CASE).unwrap();
        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let mut result = execute_fixture_v2(&loaded, &mut memory);
        assert_eq!(result.backend, Backend::Interpreter);
        assert!(matches!(result.outcome, Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        for backend in [Backend::Jit, Backend::NativeX86] {
            let mut relabeled = result.clone();
            relabeled.backend = backend;
            assert!(relabeled.validate_for(&loaded).is_err());
        }
        result.input_sha256 = "00".repeat(32);
        assert!(result.validate_for(&loaded).is_err());

        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let mut result = execute_fixture_v2(&loaded, &mut memory);
        let Observation::Available { value: snapshot } = &mut result.snapshot else {
            panic!("completed DIVSS profile must include a snapshot");
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0].replace_range(0..8, "00000000");
        assert!(result.validate_for(&loaded).is_err());
        assert!(
            od_jit::compile(&[0xf3, 0x0f, 0x5e, 0x00]).is_err(),
            "DIVSS m32 remains JIT-denied"
        );
    }
}

#[cfg(test)]
mod divss_memory_unmasked_profile_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture, Outcome};

    const PE_CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38ai_divss_m32_unmasked_pe.case.json"
    );

    #[test]
    fn immutable_schema_result_status_controls_exception_and_backend_tampering_fail_closed() {
        let loaded = Fixture::from_json(PE_CASE).unwrap();
        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        assert_eq!(result.backend, Backend::Interpreter);
        assert!(matches!(result.outcome, Outcome::Exception {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        result.validate_for(&loaded).unwrap();

        let literal_cases: [&[u8]; 3] = [
            PE_CASE,
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ai_divss_m32_unmasked_ie.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ai_divss_m32_unmasked_ze.case.json"
            ),
        ];
        for bytes in literal_cases {
            let literal = Fixture::from_json(bytes).expect("literal S2-38ai fixture");
            let mut literal_memory = FlatMemory::from_fixture(&literal.fixture).unwrap();
            let literal_result = execute_fixture_v2(&literal, &mut literal_memory);
            assert!(matches!(literal_result.outcome, Outcome::Exception {}));
            literal_result.validate_for(&literal).unwrap();
        }

        for rip in [0x0000_8000_0000_0000, 0x0000_7fff_ffff_fffe] {
            let mut bad_fetch = loaded.fixture.clone();
            bad_fetch.expected_exit = ExpectedExit::Exception;
            bad_fetch.initial_state.rip = HexU64(rip);
            let code = bad_fetch
                .memory
                .iter_mut()
                .find(|region| region.region_id == "code")
                .unwrap();
            code.guest_address = HexU64(rip);
            bad_fetch.stop_rip = Some(HexU64(rip + 4));
            let bad_fetch = Fixture::from_json(&bad_fetch.to_json().unwrap()).unwrap();
            let mut bad_fetch_memory = FlatMemory::from_fixture(&bad_fetch.fixture).unwrap();
            let bad_fetch_result = execute_fixture_v2(&bad_fetch, &mut bad_fetch_memory);
            assert!(matches!(bad_fetch_result.outcome, Outcome::Exception {}));
            let Observation::Available { value: snapshot } = &bad_fetch_result.snapshot else {
                panic!("fetch exception snapshot required")
            };
            assert_eq!(snapshot.state, bad_fetch.fixture.initial_state);
            let Observation::Available {
                value: Some(exception),
            } = &snapshot.exception
            else {
                panic!("fetch exception detail required")
            };
            assert_eq!(exception.vector, 13);
            assert_eq!(
                exception.error_code,
                Observation::Available { value: HexU64(0) }
            );
            bad_fetch_result.validate_for(&bad_fetch).unwrap();
        }

        for backend in [Backend::Jit, Backend::NativeX86] {
            let mut tampered = result.clone();
            tampered.backend = backend;
            assert!(tampered.validate_for(&loaded).is_err());
        }
        let mut bad_control = result.clone();
        let Observation::Available { value } = &mut bad_control.snapshot else {
            panic!("snapshot required")
        };
        value
            .divss_memory_rax_unmasked_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = false;
        assert!(bad_control.validate_for(&loaded).is_err());

        let mut bad_status = result.clone();
        let Observation::Available { value } = &mut bad_status.snapshot else {
            panic!("snapshot required")
        };
        value.state.sse.as_mut().unwrap().mxcsr = HexU64(0x0c00);
        assert!(bad_status.validate_for(&loaded).is_err());

        let mut bad_exception = result.clone();
        let Observation::Available { value } = &mut bad_exception.snapshot else {
            panic!("snapshot required")
        };
        let Observation::Available {
            value: Some(exception),
        } = &mut value.exception
        else {
            panic!("exception required")
        };
        exception.vector = 6;
        assert!(bad_exception.validate_for(&loaded).is_err());

        let mut bad_outcome = result.clone();
        bad_outcome.outcome = Outcome::StopAddress {};
        assert!(bad_outcome.validate_for(&loaded).is_err());

        let mut wrong_profile_field = loaded.fixture.clone();
        let controls = loaded.fixture.divss_memory_rax_unmasked_controls.unwrap();
        wrong_profile_field.divss_controls = Some(od_testkit::v2::DivpsControlSnapshot {
            sse_available: controls.sse_available,
            cr0_em: controls.cr0_em,
            cr0_ts: controls.cr0_ts,
            cr4_osfxsr: controls.cr4_osfxsr,
            cr4_osxmmexcpt: controls.cr4_osxmmexcpt,
        });
        assert!(wrong_profile_field.validate().is_err());

        let mut unexpected_json: serde_json::Value = serde_json::from_slice(PE_CASE).unwrap();
        unexpected_json["author_unknown"] = serde_json::json!(true);
        assert!(Fixture::from_json(&serde_json::to_vec(&unexpected_json).unwrap()).is_err());

        let mut native_denied = result.clone();
        native_denied.backend = Backend::NativeX86;
        assert!(native_denied.validate_for(&loaded).is_err());
        assert!(od_jit::compile(&[0xf3, 0x0f, 0x5e, 0x00]).is_err());

        let mut masked = Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_37do_divss_m32_memory_rax.case.json"
        ))
        .unwrap();
        assert_eq!(
            masked.fixture.profile,
            od_testkit::v2::Profile::LongDivssMemoryRaxV1
        );
        assert!(masked.fixture.divss_memory_rax_unmasked_controls.is_none());
        let data = masked
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "data")
            .unwrap();
        assert!(data.permissions.read && !data.permissions.write && !data.permissions.execute);
        let mut writable_old = masked.fixture.clone();
        writable_old
            .memory
            .iter_mut()
            .find(|region| region.region_id == "data")
            .unwrap()
            .permissions
            .write = true;
        assert!(
            writable_old.validate().is_err(),
            "S2-37do read-only contract changed"
        );
        masked.fixture.expected_exit = ExpectedExit::StopAddress;
        masked.fixture.validate().unwrap();
    }
}

#[cfg(test)]
mod native_xorpd_corpus_tests {
    use super::*;
    use od_testkit::v2;
    use od_testkit::v2::{Fixture, Outcome};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn loaded_case() -> od_testkit::v2::LoadedFixture {
        let fixture = generate_native_xorpd_fixture(NATIVE_XORPD_FIXED_SEEDS[0], 0);
        Fixture::from_json(&fixture.to_json().unwrap()).unwrap()
    }

    #[test]
    fn mandatory_unsupported_interpreter_result_fails_verification() {
        let loaded = loaded_case();
        let mut result = run_native_xorpd_interpreter(&loaded).unwrap();
        result.outcome = Outcome::Unsupported {
            reason: "synthetic unsupported outcome for verifier rejection test".into(),
        };
        assert!(
            validate_native_xorpd_result(&loaded, &result)
                .unwrap_err()
                .contains("mandatory interpreter execution did not complete")
        );
    }

    #[test]
    fn wrong_mandatory_profile_fails_verification() {
        let loaded = loaded_case();
        let mut result = run_native_xorpd_interpreter(&loaded).unwrap();
        result.profile = od_testkit::v2::Profile::LongXorpdRegV1;
        assert!(
            validate_native_xorpd_result(&loaded, &result)
                .unwrap_err()
                .contains("mandatory interpreter execution did not complete")
        );
    }

    #[test]
    fn result_mismatch_fails_independent_oracle_comparison() {
        let loaded = loaded_case();
        let mut result = run_native_xorpd_interpreter(&loaded).unwrap();
        let Observation::Available { value: snapshot } = &mut result.snapshot else {
            panic!("completed interpreter result must include a snapshot");
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0] = "00".repeat(16);
        assert!(
            validate_native_xorpd_result(&loaded, &result)
                .unwrap_err()
                .contains("independent XOR oracle")
        );
    }

    #[test]
    fn missing_case_result_digest_corruption_and_mismatch_fail_closed() {
        let loaded = loaded_case();
        let mut result = run_native_xorpd_interpreter(&loaded).unwrap();
        result.snapshot = Observation::Unavailable {
            reason: "synthetic missing result snapshot".into(),
        };
        assert!(
            validate_native_xorpd_result(&loaded, &result)
                .unwrap_err()
                .contains("interpreter result is missing")
        );
        assert!(
            validate_native_xorpd_file_count(1023, 1024)
                .unwrap_err()
                .contains("expected 1024 case files")
        );
        let bytes = loaded.fixture.to_json().unwrap();
        let digest = sha256_hex(&bytes);
        assert!(validate_native_xorpd_case_digest(&bytes, &digest, "case").is_ok());
        assert!(
            validate_native_xorpd_case_digest(b"corrupt", &digest, "case")
                .unwrap_err()
                .contains("digest mismatch")
        );
    }

    #[test]
    fn per_fixture_reducer_writes_verified_no_mismatch_report_without_touching_corpus() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let loaded = loaded_case();
        let original_bytes = loaded.fixture.to_json().unwrap();
        let reordered_value: serde_json::Value = serde_json::from_slice(&original_bytes).unwrap();
        let reordered_bytes = serde_json::to_vec(&reordered_value).unwrap();
        assert_ne!(reordered_bytes, original_bytes);
        let whitespace_bytes = [b" \n".as_slice(), &original_bytes, b" \n".as_slice()].concat();
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        for (suffix, input_bytes) in [
            ("canonical", original_bytes.as_slice()),
            ("whitespace", whitespace_bytes.as_slice()),
            ("reordered", reordered_bytes.as_slice()),
        ] {
            let input = std::env::temp_dir().join(format!(
                "s2-42b-input-{}-{unique}-{suffix}.json",
                std::process::id()
            ));
            let output = format!(
                "{NATIVE_XORPD_REDUCE_WORK_DIR}/test-{}-{unique}-{suffix}",
                std::process::id()
            );
            fs::write(&input, input_bytes).unwrap();
            let args = vec![
                input.to_string_lossy().into_owned(),
                "--limit".into(),
                "4".into(),
                "--output-dir".into(),
                output.clone(),
            ];
            reduce_native_xorpd_inner(&args).unwrap();
            let output_path = workspace_root().join(&output);
            assert_eq!(
                fs::read(output_path.join("original.case.json")).unwrap(),
                input_bytes
            );
            for index in 1..=2 {
                let result = v2::RunResult::from_json(
                    &fs::read(output_path.join(format!("initial-{index}.result.json"))).unwrap(),
                )
                .unwrap();
                assert_eq!(result.input_sha256, sha256_hex(input_bytes));
            }
            let expected = v2::RunResult::from_json(
                &fs::read(output_path.join("expected-original.result.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(expected.input_sha256, sha256_hex(input_bytes));
            assert!(!output_path.join("reduced.case.json").exists());
            let report: serde_json::Value =
                serde_json::from_slice(&fs::read(output_path.join("report.json")).unwrap())
                    .unwrap();
            assert_eq!(report["stop_reason"], "no_initial_mismatch");
            assert_eq!(report["native"], "not_run");
            assert_eq!(report["corpus_modified"], false);
            assert_eq!(report["output_files"]["reduced_fixture"], false);
            assert_eq!(
                report["result_sha256"]["initial"][0],
                sha256_hex(&fs::read(output_path.join("initial-1.result.json")).unwrap())
            );
            assert_eq!(
                report["result_sha256"]["expected_original"],
                sha256_hex(&fs::read(output_path.join("expected-original.result.json")).unwrap())
            );
            assert!(output_path.starts_with(workspace_root().join(NATIVE_XORPD_REDUCE_WORK_DIR)));
            assert!(!output_path.starts_with(workspace_root().join(NATIVE_XORPD_WORK_DIR)));
            fs::remove_dir_all(output_path).unwrap();
            fs::remove_file(input).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use od_testkit::v2;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn divps_memory_unmasked_full_controls_match_independent_rational_oracle() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38aq_divps_m128_masked_ze_qnan_success.case.json"
        ))
        .unwrap();
        let vectors = [
            (
                "ie_ze_de_pe",
                [0, 0x3f80_0000, 1, 0x3f80_0000],
                [0, 0, 0x3f80_0000, 0x4040_0000],
                0b00_0111,
                true,
            ),
            (
                "exact_tiny",
                [0x0080_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x4000_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                0,
                false,
            ),
            (
                "half_min_subnormal",
                [1, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x4000_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                1 << 1,
                true,
            ),
            (
                "max_subnormal_wpr",
                [0x0080_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x3f80_0001, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                0,
                true,
            ),
            (
                "minnormal_wpr_tie",
                [0x3fff_ffff, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x7f00_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                0,
                true,
            ),
            (
                "overflow_pe",
                [0x7f7f_ffff, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x0080_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                0,
                true,
            ),
            (
                "large_gap",
                [1, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x7f7f_ffff, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                1 << 1,
                true,
            ),
            (
                "infinity_over_zero",
                [0x7f80_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                0,
                false,
            ),
            (
                "subnormal_over_negative_zero",
                [1, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                [0x8000_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000],
                1 << 2,
                false,
            ),
        ];
        let lane_bytes = |lanes: [u32; 4]| {
            lanes
                .iter()
                .flat_map(|lane| lane.to_le_bytes())
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mut runs = 0usize;
        for (stem, lhs, rhs, pre_flags, inexact) in vectors {
            for rc in 0..4u32 {
                for sticky in 0..64u32 {
                    for mask_bits in 0..16u32 {
                        for osxmmexcpt in [false, true] {
                            let masks = ((mask_bits & 1) << 7)
                                | (((mask_bits >> 1) & 1) << 8)
                                | (((mask_bits >> 2) & 1) << 9)
                                | (1 << 10)
                                | (1 << 11)
                                | (((mask_bits >> 3) & 1) << 12);
                            let pre_unmasked = pre_flags & !(mask_bits & 0b0111) != 0;
                            let post_unmasked = !pre_unmasked && inexact && mask_bits & 0b1000 == 0;
                            let mut loaded = template.clone();
                            {
                                let fixture = &mut loaded.fixture;
                                fixture.case_id = format!(
                                    "s2_38aq_{stem}_rc{rc}_sticky{sticky}_m{mask_bits}_os{}",
                                    u8::from(osxmmexcpt)
                                );
                                fixture.initial_state.sse.as_mut().unwrap().xmm[0] =
                                    lane_bytes(lhs);
                                fixture.memory[1].initial_bytes_hex = lane_bytes(rhs);
                                fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                    HexU64(u64::from(masks | (rc << 13) | sticky));
                                fixture
                                    .divps_memory_rax_unmasked_controls
                                    .as_mut()
                                    .unwrap()
                                    .cr4_osxmmexcpt = osxmmexcpt;
                                fixture.expected_exit = if pre_unmasked || post_unmasked {
                                    v2::ExpectedExit::Exception
                                } else {
                                    v2::ExpectedExit::StopAddress
                                };
                            }
                            let bytes = loaded.fixture.to_json().unwrap();
                            let loaded = v2::Fixture::from_json(&bytes).unwrap();
                            let case_id = loaded.fixture.case_id.clone();
                            loaded
                                .fixture
                                .validate()
                                .unwrap_or_else(|error| panic!("{case_id}: {error:?}"));
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result
                                .validate_for(&loaded)
                                .unwrap_or_else(|error| panic!("{case_id}: {error:?}"));
                            runs += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(runs, 73_728);

        // Directed NaN witnesses extend the product without multiplying its
        // dimensions: signed SNaNs in both operand positions, plus lhs QNaN
        // selection while the original rhs is still a signaling NaN.
        for (stem, lhs0, rhs0) in [
            ("positive_snan_lhs", 0x7f81_2345, 0x3f80_0000),
            ("negative_snan_rhs", 0x3f80_0000, 0xff81_2345),
            ("lhs_qnan_rhs_snan_ie", 0x7fc1_2345, 0xff81_2345),
        ] {
            let mut loaded = template.clone();
            loaded.fixture.case_id = format!("s2_38aq_{stem}");
            loaded.fixture.initial_state.sse.as_mut().unwrap().xmm[0] =
                lane_bytes([lhs0, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000]);
            loaded.fixture.memory[1].initial_bytes_hex =
                lane_bytes([rhs0, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000]);
            loaded.fixture.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(0x1f80);
            loaded.fixture.expected_exit = v2::ExpectedExit::StopAddress;
            let bytes = loaded.fixture.to_json().unwrap();
            let loaded = v2::Fixture::from_json(&bytes).unwrap();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result
                .validate_for(&loaded)
                .unwrap_or_else(|error| panic!("{}: {error:?}", loaded.fixture.case_id));
            let actual = match result.snapshot {
                Observation::Available { value } => value,
                _ => panic!("{}: missing snapshot", loaded.fixture.case_id),
            };
            assert_eq!(actual.state.sse.unwrap().mxcsr.get() & 1, 1, "{stem}");
        }
    }

    struct Files(PathBuf);

    impl Files {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "od-runner-cli-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).to_str().unwrap().to_string()
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn v2_repne_entry_probe_is_overflow_safe_at_stop_and_budget_boundaries() {
        let mut loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_19q_scasb_zero_arbitrary_flags.case.json"
        ))
        .unwrap();
        loaded.fixture.memory[0].guest_address = HexU64(0);
        loaded.fixture.memory[0].permissions.execute = false;
        loaded.fixture.initial_state.rip = HexU64(u64::MAX);
        loaded.fixture.stop_rip = Some(HexU64(u64::MAX));
        loaded.fixture.instruction_budget = 0;
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let stop = execute_fixture_v2(&loaded, &mut memory);
        assert!(matches!(stop.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            stop.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );

        loaded.fixture.stop_rip = None;
        loaded.fixture.expected_exit = v2::ExpectedExit::InstructionBudgetExhausted;
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let budget = execute_fixture_v2(&loaded, &mut memory);
        assert!(matches!(
            budget.outcome,
            v2::Outcome::InstructionBudgetExhausted {}
        ));
        assert_eq!(
            budget.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
    }

    #[test]
    fn frndint_signed_zero_literal_fnstsw_fixture_preserves_state_and_sign() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31dc_frndint_negative_zero_fnstsw.case.json"
        ))
        .expect("S2-31dc signed-zero fixture schema");
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31dc signed-zero composition must be observable");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0004));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6d20);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        let top = ((before.status_word.0 >> 11) & 7) as usize;
        assert_eq!(top, 5);
        assert_eq!(observed.registers[top], "00000000000000000080");
        assert_eq!(observed.tag_word, before.tag_word);
        assert_eq!(observed.status_word, HexU64(0x6d20));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, initial.rip);
        assert_eq!(observed.data_pointer, before.data_pointer);
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != top {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    #[test]
    fn fld1_fldz_schema_fixtures_execute_and_jit_stays_denied() {
        for bytes in [
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_30bn_fld1.case.json").as_slice(),
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_30bn_fldz.case.json").as_slice(),
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_30bn_fld1_fnstsw.case.json")
                .as_slice(),
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_30bn_fldz_fnstsw.case.json")
                .as_slice(),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-30bn fixture schema");
            let code = &fixture.fixture.memory[0].initial_bytes_hex;
            let code: Vec<u8> = code
                .as_bytes()
                .chunks_exact(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect();
            assert!(od_jit::compile(&code).is_err());
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "case={} outcome={:?}",
                fixture.fixture.case_id,
                result.outcome
            );
            let instruction_count = (code.len() / 2) as u64;
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(instruction_count)
                },
                "case={}",
                fixture.fixture.case_id
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("FLD1/FLDZ fixture must provide a complete snapshot");
            };
            let initial = &fixture.fixture.initial_state;
            let before_x87 = initial.x87.as_ref().unwrap();
            let after_x87 = value.state.x87.as_ref().unwrap();
            let is_fld1 = code[1] == 0xe8;
            let result_bytes = if is_fld1 {
                "0000000000000080ff3f"
            } else {
                "00000000000000000000"
            };
            let result_tag = if is_fld1 { 0 } else { 1 };
            assert_eq!(
                value.state.rip,
                HexU64(initial.rip.get() + code.len() as u64)
            );
            assert_eq!(after_x87.status_word, HexU64(0x3800));
            assert_eq!(after_x87.registers[7], result_bytes);
            assert_eq!((after_x87.tag_word.get() >> 14) & 3, result_tag);
            assert_eq!(after_x87.instruction_pointer, initial.rip);
            assert_eq!(after_x87.control_word, before_x87.control_word);
            assert_eq!(after_x87.data_pointer, before_x87.data_pointer);
            assert_eq!(after_x87.last_opcode, before_x87.last_opcode);
            for physical in 0..7 {
                assert_eq!(
                    after_x87.registers[physical],
                    before_x87.registers[physical]
                );
                let shift = physical * 2;
                assert_eq!(
                    (after_x87.tag_word.get() >> shift) & 3,
                    (before_x87.tag_word.get() >> shift) & 3
                );
            }
            assert_eq!(
                value.state.gpr[0].get() & 0xffff,
                if code.len() == 4 { 0x3800 } else { 0 }
            );
        }
    }

    #[test]
    fn fld1_occupied_destination_fixture_rejects_without_retirement_or_mutation() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30bn_fld1_occupied_destination_rejects.case.json"
        ))
        .expect("S2-30bn occupied-destination rejection fixture schema");
        assert!(od_jit::compile(&[0xd9, 0xe8]).is_err());
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("rejected FLD1 must preserve a complete state snapshot");
        };
        assert_eq!(value.state.rip, fixture.fixture.initial_state.rip);
        assert_eq!(value.state.x87, fixture.fixture.initial_state.x87);
    }

    #[test]
    fn frndint_small_normal_literal_fnstsw_fixture_rounds_to_negative_zero() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31di_frndint_min_normal_to_negative_zero_fnstsw.case.json"
        ))
        .expect("S2-31di minNormal fixture schema");
        assert!(od_jit::compile(&[0xd9, 0xfc]).is_err());
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31di composition must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0004));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6d21);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        let top = ((before.status_word.0 >> 11) & 7) as usize;
        assert_eq!(top, 5);
        assert_eq!(observed.registers[top], "00000000000000000080");
        assert_eq!(observed.tag_word.0 & (3 << (top * 2)), 1 << (top * 2));
        assert_eq!(observed.status_word, HexU64(0x6d21));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, initial.rip);
        assert_eq!(observed.data_pointer, before.data_pointer);
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != top {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    #[test]
    fn frndint_seeded_subnormal_literal_fnstsw_fixture_records_project_state() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31do_frndint_seeded_subnormal_fnstsw.case.json"
        ))
        .expect("S2-31do seeded subnormal fixture schema");
        assert!(od_jit::compile(&[0xd9, 0xfc]).is_err());
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31do seeded fixture must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0004));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6d23);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        let top = ((before.status_word.0 >> 11) & 7) as usize;
        assert_eq!(top, 5);
        assert_eq!(observed.registers[top], "00000000000000000000");
        assert_eq!(observed.tag_word.0 & (3 << (top * 2)), 1 << (top * 2));
        assert_eq!(observed.status_word, HexU64(0x6d23));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, initial.rip);
        assert_eq!(observed.data_pointer, before.data_pointer);
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != top {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    #[test]
    fn frndint_fld_pseudo_denormal_literal_sets_de_only_during_arithmetic() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31dp_frndint_fld_pseudo_denormal_fnstsw.case.json"
        ))
        .expect("S2-31dp pseudo-denormal composition fixture schema");
        assert!(od_jit::compile(&[0xd9, 0xfc]).is_err());
        let initial = fixture.fixture.initial_state.clone();
        let initial_x87 = initial.x87.as_ref().unwrap();
        assert_eq!(initial_x87.status_word.0 & 0x0002, 0);
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(3) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31dp fixture must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0006));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x3822);
        let observed = value.state.x87.unwrap();
        let top = 7;
        assert_eq!(observed.registers[top], "00000000000000000000");
        assert_eq!(observed.tag_word.0 & (3 << (top * 2)), 1 << (top * 2));
        assert_eq!(observed.status_word, HexU64(0x3822));
        assert_eq!(observed.instruction_pointer, HexU64(0x0010_0002));
        assert_eq!(observed.data_pointer, HexU64(0x0040_0000));
        assert_eq!(observed.control_word, initial_x87.control_word);
    }

    #[test]
    fn frndint_large_exact_integer_literal_fnstsw_fixture_preserves_raw_value() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31dd_frndint_large_exact_integer_fnstsw.case.json"
        ))
        .expect("S2-31dd exact-integer fixture schema");
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31dd fixture must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0004));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6d20);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        let top = ((before.status_word.0 >> 11) & 7) as usize;
        assert_eq!(top, 5);
        assert_eq!(observed.registers[top], "bc9a785634125aa53e40");
        assert_eq!(observed.registers[top], before.registers[top]);
        assert_eq!(observed.tag_word, before.tag_word);
        assert_eq!(observed.status_word, HexU64(0x6d20));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, initial.rip);
        assert_eq!(observed.data_pointer, before.data_pointer);
        assert_eq!(observed.last_opcode, before.last_opcode);
    }

    #[test]
    fn frndint_loaded_negative_infinity_literal_fixture_preserves_raw_value() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31de_frndint_negative_infinity_fnstsw.case.json"
        ))
        .expect("S2-31de FLD/FRNDINT fixture schema");
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(3) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31de composition must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0006));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6520);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        assert_eq!((observed.status_word.0 >> 11) & 7, 4);
        assert_eq!(observed.registers[4], "0000000000000080ffff");
        assert_eq!(observed.tag_word.0 & (3 << 8), 2 << 8);
        assert_eq!(observed.status_word, HexU64(0x6520));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, HexU64(initial.rip.0 + 2));
        assert_eq!(observed.data_pointer, HexU64(0x0000000000400000));
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != 4 {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    #[test]
    fn frndint_loaded_quiet_nan_literal_fixture_preserves_payload_and_status() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31df_frndint_quiet_nan_fnstsw.case.json"
        ))
        .expect("S2-31df FLD/FRNDINT fixture schema");
        let code = fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31df code region")
            .initial_bytes_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&[0xd9, 0xfc]).is_err(),
            "FRNDINT remains JIT-denied"
        );
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(3) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31df composition must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_0006));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6520);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        assert_eq!((observed.status_word.0 >> 11) & 7, 4);
        assert_eq!(observed.registers[4], "efcdab89674523c1ff7f");
        assert_eq!(observed.tag_word.0 & (3 << 8), 2 << 8);
        assert_eq!(observed.status_word, HexU64(0x6520));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, HexU64(initial.rip.0 + 2));
        assert_eq!(observed.data_pointer, HexU64(0x0000000000400000));
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != 4 {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    #[test]
    fn frndint_loaded_signaling_nan_fnclex_literal_fixture_quiets_and_clears_ie() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31dg_frndint_signaling_nan_fnclex.case.json"
        ))
        .expect("S2-31dg FLD/FRNDINT/FNSTSW/FNCLEX fixture schema");
        let code = fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31dg code region")
            .initial_bytes_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(od_jit::compile(&[0xd9, 0xfc]).is_err());
        assert!(od_jit::compile(&code).is_err());
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(6) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31dg composition must expose the complete state");
        };
        assert_eq!(value.state.rip, HexU64(0x0010_000c));
        assert_eq!(value.state.gpr[0].0 & 0xffff, 0x6521);
        let observed = value.state.x87.unwrap();
        let before = initial.x87.unwrap();
        assert_eq!((observed.status_word.0 >> 11) & 7, 4);
        assert_eq!(observed.registers[4], "efcdab89674523c1ff7f");
        assert_eq!(observed.tag_word.0 & (3 << 8), 2 << 8);
        assert_eq!(observed.status_word, HexU64(0x6500));
        assert_eq!(observed.control_word, before.control_word);
        assert_eq!(observed.instruction_pointer, HexU64(initial.rip.0 + 10));
        assert_eq!(observed.data_pointer, HexU64(0x0000000000400000));
        assert_eq!(observed.last_opcode, before.last_opcode);
        for physical in 0..8 {
            if physical != 4 {
                assert_eq!(observed.registers[physical], before.registers[physical]);
            }
        }
    }

    fn old() -> LoadedFixture {
        Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/s0_09_mov_imm64.case.json"
        ))
        .unwrap()
    }

    #[test]
    fn interpreter_internal_invariant_failure_is_a_harness_error() {
        use od_isa::{DecodeErrorOrExecute, ExecuteError};
        assert!(matches!(
            interpreter_failure(DecodeErrorOrExecute::Execute(
                ExecuteError::UnexpectedCoreExit {
                    exit: od_isa::execute::RunExit::InstructionBudgetExhausted,
                }
            )),
            ExecutionFailure::Harness(_)
        ));
        assert!(matches!(
            interpreter_failure(DecodeErrorOrExecute::Execute(
                ExecuteError::InvalidInstructionPointer { rip: 1 }
            )),
            ExecutionFailure::Unsupported(_)
        ));
    }

    #[test]
    fn real_v2_execution_projects_injected_page_fault_and_backend_error_distinctly() {
        use od_isa::memory::{AccessKind, ArchitecturalFault, MemoryError};
        let input = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
        ))
        .unwrap();
        for error in [
            MemoryError::Architectural(ArchitecturalFault {
                vector: 14,
                error_code: Some(6),
                linear_address: Some(0x1000),
            }),
            MemoryError::Backend("injected".into()),
        ] {
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&input.fixture).unwrap();
            let before = memory.snapshot();
            memory.inject_once(0x1000, AccessKind::Write, error.clone());
            let result = execute_fixture_v2(&input, &mut memory);
            result.validate_for(&input).unwrap();
            let Observation::Available { value: observed } = &result.snapshot else {
                panic!("observed interpreter state");
            };
            assert_eq!(observed.memory, before);
            assert_eq!(observed.state.gpr[0], HexU64(12));
            assert_eq!(observed.state.rip, HexU64(0x4007));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(2) }
            );
            if matches!(error, MemoryError::Architectural(_)) {
                assert!(matches!(result.outcome, v2::Outcome::Exception {}));
                let Observation::Available { value: Some(fault) } = &observed.exception else {
                    panic!("observed page fault");
                };
                assert_eq!(fault.vector, 14);
                assert_eq!(
                    fault.error_code,
                    Observation::Available { value: HexU64(6) }
                );
                assert_eq!(
                    fault.fault_address,
                    Observation::Available {
                        value: HexU64(0x1000)
                    }
                );
                assert_eq!(fault.faulting_rip, HexU64(0x4007));
            } else {
                assert!(matches!(result.outcome, v2::Outcome::HarnessError { .. }));
                assert_eq!(observed.exception, Observation::Available { value: None });
            }
        }
    }

    // Synthetic snapshots exercise CLI plumbing and validation only, not CPU execution.
    fn synthetic(input: &v2::LoadedFixture) -> v2::RunResult {
        let mut state = input.fixture.initial_state.clone();
        state.rip = input.fixture.stop_rip.unwrap();
        v2::RunResult {
            schema_version: 2,
            case_id: input.fixture.case_id.clone(),
            input_sha256: input.input_sha256.clone(),
            profile: input.fixture.profile,
            backend: Backend::Interpreter,
            outcome: v2::Outcome::StopAddress {},
            instructions_executed: Observation::Unavailable {
                reason: "synthetic infrastructure test".into(),
            },
            snapshot: Observation::Available {
                value: v2::Snapshot {
                    state,
                    rflags_defined: HexU64(v2::INTEGER_FLAGS),
                    memory: od_testkit::memory::FlatMemory::from_fixture(&input.fixture)
                        .unwrap()
                        .snapshot(),
                    xorpd_prerequisites: input.fixture.xorpd_prerequisites,
                    minss_invalid_controls: input.fixture.minss_invalid_controls,
                    maxss_unmasked_controls: input.fixture.maxss_unmasked_controls,
                    minsd_unmasked_controls: input.fixture.minsd_unmasked_controls,
                    maxsd_unmasked_controls: input.fixture.maxsd_unmasked_controls,
                    minpd_unmasked_controls: input.fixture.minpd_unmasked_controls,
                    minps_unmasked_controls: input.fixture.minps_unmasked_controls,
                    maxps_unmasked_controls: input.fixture.maxps_unmasked_controls,
                    maxpd_unmasked_controls: input.fixture.maxpd_unmasked_controls,
                    cvtdq2pd_controls: input.fixture.cvtdq2pd_controls,
                    cvtdq2pd_memory_controls: input.fixture.cvtdq2pd_memory_controls,
                    cvtdq2ps_controls: input.fixture.cvtdq2ps_controls,
                    cvtdq2ps_memory_controls: input.fixture.cvtdq2ps_memory_controls,
                    cvtdq2ps_m128_unmasked_controls: input.fixture.cvtdq2ps_m128_unmasked_controls,
                    cvtps2dq_controls: input.fixture.cvtps2dq_controls,
                    cvttps2dq_controls: input.fixture.cvttps2dq_controls,
                    cvttps2dq_m128_controls: input.fixture.cvttps2dq_m128_controls,
                    cvttps2dq_m128_unmasked_controls: input
                        .fixture
                        .cvttps2dq_m128_unmasked_controls,
                    cvtps2dq_m128_controls: input.fixture.cvtps2dq_m128_controls,
                    cvtps2dq_m128_unmasked_controls: input.fixture.cvtps2dq_m128_unmasked_controls,
                    cvtpd2dq_controls: input.fixture.cvtpd2dq_controls,
                    cvttpd2dq_controls: input.fixture.cvttpd2dq_controls,
                    cvttpd2dq_m128_controls: input.fixture.cvttpd2dq_m128_controls,
                    cvtpd2dq_m128_controls: input.fixture.cvtpd2dq_m128_controls,
                    cvtpd2dq_m128_unmasked_controls: input.fixture.cvtpd2dq_m128_unmasked_controls,
                    cvttpd2dq_m128_unmasked_controls: input
                        .fixture
                        .cvttpd2dq_m128_unmasked_controls,
                    sqrtss_controls: input.fixture.sqrtss_controls,
                    sqrtsd_controls: input.fixture.sqrtsd_controls,
                    sqrtps_controls: input.fixture.sqrtps_controls,
                    sqrtpd_controls: input.fixture.sqrtpd_controls,
                    subpd_controls: input.fixture.subpd_controls,
                    subpd_memory_rax_unmasked_controls: input
                        .fixture
                        .subpd_memory_rax_unmasked_controls,
                    mulpd_controls: input.fixture.mulpd_controls,
                    mulpd_memory_rax_unmasked_controls: input
                        .fixture
                        .mulpd_memory_rax_unmasked_controls,
                    addpd_controls: input.fixture.addpd_controls,
                    addpd_memory_rax_unmasked_controls: input
                        .fixture
                        .addpd_memory_rax_unmasked_controls,
                    cvtpd2ps_controls: input.fixture.cvtpd2ps_controls,
                    addsd_controls: input.fixture.addsd_controls,
                    addss_controls: input.fixture.addss_controls,
                    addps_controls: input.fixture.addps_controls,
                    divpd_controls: input.fixture.divpd_controls,
                    divpd_memory_rax_unmasked_controls: input
                        .fixture
                        .divpd_memory_rax_unmasked_controls,
                    divsd_controls: input.fixture.divsd_controls,
                    divps_controls: input.fixture.divps_controls,
                    divps_memory_rax_unmasked_controls: input
                        .fixture
                        .divps_memory_rax_unmasked_controls,
                    divss_controls: input.fixture.divss_controls,
                    divss_memory_rax_unmasked_controls: input
                        .fixture
                        .divss_memory_rax_unmasked_controls,
                    mulsd_controls: input.fixture.mulsd_controls,
                    mulss_controls: input.fixture.mulss_controls,
                    mulss_memory_rax_unmasked_controls: input
                        .fixture
                        .mulss_memory_rax_unmasked_controls,
                    mulps_controls: input.fixture.mulps_controls,
                    subps_controls: input.fixture.subps_controls,
                    subsd_controls: input.fixture.subsd_controls,
                    subsd_memory_rax_unmasked_controls: input
                        .fixture
                        .subsd_memory_rax_unmasked_controls,
                    mulsd_memory_rax_unmasked_controls: input
                        .fixture
                        .mulsd_memory_rax_unmasked_controls,
                    divsd_memory_rax_unmasked_controls: input
                        .fixture
                        .divsd_memory_rax_unmasked_controls,
                    subss_controls: input.fixture.subss_controls,
                    cvtss2sd_controls: input.fixture.cvtss2sd_controls,
                    cvtsd2ss_controls: input.fixture.cvtsd2ss_controls,
                    cvtpi2pd_memory_controls: input.fixture.cvtpi2pd_memory_controls,
                    cvtpi2pd_register_controls: input.fixture.cvtpi2pd_register_controls,
                    cvtpi2ps_memory_controls: input.fixture.cvtpi2ps_memory_controls,
                    cvtpi2ps_register_controls: input.fixture.cvtpi2ps_register_controls,
                    cvttps2pi_memory_controls: input.fixture.cvttps2pi_memory_controls,
                    cvtps2pi_memory_controls: input.fixture.cvtps2pi_memory_controls,
                    cvtps2pi_register_controls: input.fixture.cvtps2pi_register_controls,
                    cvtpd2pi_register_controls: input.fixture.cvtpd2pi_register_controls,
                    cvttpd2pi_register_controls: input.fixture.cvttpd2pi_register_controls,
                    cvttpd2pi_memory_controls: input.fixture.cvttpd2pi_memory_controls,
                    cvtpd2pi_memory_controls: input.fixture.cvtpd2pi_memory_controls,
                    cvtps2pd_controls: input.fixture.cvtps2pd_controls,
                    cvtps2pd_m64_controls: input.fixture.cvtps2pd_m64_controls,
                    cvtss2sd_m32_controls: input.fixture.cvtss2sd_m32_controls,
                    cvtsd2ss_m64_controls: input.fixture.cvtsd2ss_m64_controls,
                    cvtpd2ps_m128_controls: input.fixture.cvtpd2ps_m128_controls,
                    comiss_ucomiss_controls: input.fixture.comiss_ucomiss_controls,
                    cmpss_controls: input.fixture.cmpss_controls,
                    cmpsd_controls: input.fixture.cmpsd_controls,
                    cmppd_controls: input.fixture.cmppd_controls,
                    cmpps_controls: input.fixture.cmpps_controls,
                    comisd_ucomisd_controls: input.fixture.comisd_ucomisd_controls,
                    comisd_memory_rax_controls: input.fixture.comisd_memory_rax_controls,
                    comisd_memory_rax_invalid_controls: input
                        .fixture
                        .comisd_memory_rax_invalid_controls,
                    ucomisd_memory_rax_controls: input.fixture.ucomisd_memory_rax_controls,
                    ucomisd_memory_rax_invalid_controls: input
                        .fixture
                        .ucomisd_memory_rax_invalid_controls,
                    comiss_memory_rax_controls: input.fixture.comiss_memory_rax_controls,
                    comiss_memory_invalid_rax_controls: input
                        .fixture
                        .comiss_memory_invalid_rax_controls,
                    ucomiss_memory_rax_controls: input.fixture.ucomiss_memory_rax_controls,
                    ucomiss_memory_invalid_rax_controls: input
                        .fixture
                        .ucomiss_memory_invalid_rax_controls,
                    cmpss_memory_rax_controls: input.fixture.cmpss_memory_rax_controls,
                    cmpsd_memory_rax_controls: input.fixture.cmpsd_memory_rax_controls,
                    cmppd_memory_rax_controls: input.fixture.cmppd_memory_rax_controls,
                    cmpps_memory_rax_controls: input.fixture.cmpps_memory_rax_controls,
                    minsd_memory_rax_controls: input.fixture.minsd_memory_rax_controls,
                    maxss_memory_rax_controls: input.fixture.maxss_memory_rax_controls,
                    minss_memory_rax_controls: input.fixture.minss_memory_rax_controls,
                    minss_memory_unmasked_rax_controls: input
                        .fixture
                        .minss_memory_unmasked_rax_controls,
                    maxss_memory_unmasked_rax_controls: input
                        .fixture
                        .maxss_memory_unmasked_rax_controls,
                    addss_memory_rax_controls: input.fixture.addss_memory_rax_controls,
                    addss_memory_rax_unmasked_controls: input
                        .fixture
                        .addss_memory_rax_unmasked_controls,
                    subss_memory_rax_unmasked_controls: input
                        .fixture
                        .subss_memory_rax_unmasked_controls,
                    addsd_memory_rax_controls: input.fixture.addsd_memory_rax_controls,
                    addsd_memory_rax_unmasked_controls: input
                        .fixture
                        .addsd_memory_rax_unmasked_controls,
                    maxsd_memory_rax_controls: input.fixture.maxsd_memory_rax_controls,
                    minpd_memory_rax_controls: input.fixture.minpd_memory_rax_controls,
                    minps_memory_rax_controls: input.fixture.minps_memory_rax_controls,
                    sqrtps_memory_rax_controls: input.fixture.sqrtps_memory_rax_controls,
                    sqrtps_memory_rax_unmasked_controls: input
                        .fixture
                        .sqrtps_memory_rax_unmasked_controls,
                    rcpps_memory_rax_controls: input.fixture.rcpps_memory_rax_controls,
                    rcpss_memory_rax_controls: input.fixture.rcpss_memory_rax_controls,
                    rsqrtps_memory_rax_controls: input.fixture.rsqrtps_memory_rax_controls,
                    rsqrtss_memory_rax_controls: input.fixture.rsqrtss_memory_rax_controls,
                    addps_memory_rax_controls: input.fixture.addps_memory_rax_controls,
                    addps_memory_rax_unmasked_controls: input
                        .fixture
                        .addps_memory_rax_unmasked_controls,
                    subps_memory_rax_unmasked_controls: input
                        .fixture
                        .subps_memory_rax_unmasked_controls,
                    mulps_memory_rax_unmasked_controls: input
                        .fixture
                        .mulps_memory_rax_unmasked_controls,
                    sqrtss_memory_rax_controls: input.fixture.sqrtss_memory_rax_controls,
                    sqrtss_memory_rax_unmasked_controls: input
                        .fixture
                        .sqrtss_memory_rax_unmasked_controls,
                    sqrtpd_memory_rax_controls: input.fixture.sqrtpd_memory_rax_controls,
                    sqrtpd_memory_rax_unmasked_controls: input
                        .fixture
                        .sqrtpd_memory_rax_unmasked_controls,
                    sqrtsd_memory_rax_controls: input.fixture.sqrtsd_memory_rax_controls,
                    sqrtsd_memory_rax_unmasked_controls: input
                        .fixture
                        .sqrtsd_memory_rax_unmasked_controls,
                    maxpd_memory_rax_controls: input.fixture.maxpd_memory_rax_controls,
                    maxps_memory_rax_controls: input.fixture.maxps_memory_rax_controls,
                    cvtsi2sd_r32_controls: input.fixture.cvtsi2sd_r32_controls,
                    cvtsi2sd_r32_memory_controls: input.fixture.cvtsi2sd_r32_memory_controls,
                    cvtsi2ss_r32_memory_controls: input.fixture.cvtsi2ss_r32_memory_controls,
                    cvtsi2ss_r64_memory_controls: input.fixture.cvtsi2ss_r64_memory_controls,
                    cvtsi2sd_r64_controls: input.fixture.cvtsi2sd_r64_controls,
                    cvtsi2sd_r64_memory_controls: input.fixture.cvtsi2sd_r64_memory_controls,
                    cvtsi2ss_controls: input.fixture.cvtsi2ss_controls,
                    cvtss2si_controls: input.fixture.cvtss2si_controls,
                    cvtsd2si_controls: input.fixture.cvtsd2si_controls,
                    cvtsd2si_r32_memory_controls: input.fixture.cvtsd2si_r32_memory_controls,
                    cvtsd2si_r32_memory_unmasked_controls: input
                        .fixture
                        .cvtsd2si_r32_memory_unmasked_controls,
                    cvttss2si_r32_memory_unmasked_controls: input
                        .fixture
                        .cvttss2si_r32_memory_unmasked_controls,
                    cvtsd2si_r64_memory_controls: input.fixture.cvtsd2si_r64_memory_controls,
                    cvttsd2si_r32_memory_controls: input.fixture.cvttsd2si_r32_memory_controls,
                    cvttsd2si_r32_memory_unmasked_controls: input
                        .fixture
                        .cvttsd2si_r32_memory_unmasked_controls,
                    cvttsd2si_r64_memory_controls: input.fixture.cvttsd2si_r64_memory_controls,
                    cvtss2si_r32_memory_controls: input.fixture.cvtss2si_r32_memory_controls,
                    cvtss2si_r32_memory_unmasked_controls: input
                        .fixture
                        .cvtss2si_r32_memory_unmasked_controls,
                    cvtss2si_r64_memory_controls: input.fixture.cvtss2si_r64_memory_controls,
                    cvttss2si_r32_memory_controls: input.fixture.cvttss2si_r32_memory_controls,
                    cvttss2si_r64_memory_controls: input.fixture.cvttss2si_r64_memory_controls,
                    fxsave64_cr0_controls: input.fixture.fxsave64_cr0_controls,
                    fxrstor64_cr0_controls: input.fixture.fxrstor64_cr0_controls,
                    rdtsc_source_calls: None,
                    exception: Observation::Available { value: None },
                },
            },
            build: build_metadata(),
            machine: machine_metadata(),
        }
    }

    fn compare(files: &Files, case: &[u8], left: &[u8], right: &[u8]) -> ExitCode {
        for (name, bytes) in [("case", case), ("left", left), ("right", right)] {
            fs::write(files.path(name), bytes).unwrap();
        }
        compare_results(&[
            files.path("left"),
            files.path("right"),
            "--case".into(),
            files.path("case"),
            "--json".into(),
        ])
    }

    #[test]
    fn conversion_preserves_input_and_refuses_existing_output() {
        let files = Files::new();
        let bytes = old().fixture.to_json().unwrap();
        fs::write(files.path("v1"), &bytes).unwrap();
        assert_eq!(
            convert_fixture_v1(&[files.path("v1"), files.path("v2")]),
            ExitCode::SUCCESS
        );
        let output = fs::read(files.path("v2")).unwrap();
        let converted = v2::Fixture::from_json(&output).unwrap();
        assert_eq!(
            converted.fixture.converted_from_v1_sha256,
            Some(od_testkit::sha256_hex(&bytes))
        );
        assert_ne!(converted.input_sha256, od_testkit::sha256_hex(&bytes));
        for target in ["v1", "v2"] {
            assert_eq!(
                convert_fixture_v1(&[files.path("v1"), files.path(target)]),
                ExitCode::from(EXIT_INVALID_INPUT)
            );
        }
        assert_eq!(fs::read(files.path("v1")).unwrap(), bytes);
        assert_eq!(fs::read(files.path("v2")).unwrap(), output);
        assert_eq!(
            convert_fixture_v1(&[files.path("v2"), files.path("unused")]),
            ExitCode::from(EXIT_INVALID_INPUT)
        );
        assert!(!files.0.join("unused").exists());
    }

    #[test]
    fn comparison_dispatches_schemas_and_reports_mismatch_or_invalid_binding() {
        let files = Files::new();
        let v1 = old();
        let legacy = execute_fixture(&v1, Backend::Interpreter)
            .unwrap_or_else(|_| panic!("legacy fixture execution"));
        let legacy_bytes = legacy.to_json().unwrap();
        // Preserve exact source bytes: result digests bind to these bytes, not reserialization.
        let v1_bytes = include_bytes!("../../../tests/fixtures/x86/s0_09_mov_imm64.case.json");
        assert_eq!(
            compare(&files, v1_bytes, &legacy_bytes, &legacy_bytes),
            ExitCode::SUCCESS
        );
        let case = v2::Fixture::convert_v1(&v1).unwrap().to_json().unwrap();
        let loaded = v2::Fixture::from_json(&case).unwrap();
        let baseline = synthetic(&loaded);
        let baseline_bytes = baseline.to_json().unwrap();
        assert_eq!(
            compare(&files, &case, &baseline_bytes, &baseline_bytes),
            ExitCode::SUCCESS
        );
        let mut changed = baseline.clone();
        if let Observation::Available { value } = &mut changed.snapshot {
            value.state.gpr[15].0 ^= 1;
        }
        assert_eq!(
            compare(&files, &case, &baseline_bytes, &changed.to_json().unwrap()),
            ExitCode::from(EXIT_MISMATCH)
        );
        assert_eq!(
            compare(&files, &case, &legacy_bytes, &baseline_bytes),
            ExitCode::from(EXIT_INVALID_INPUT)
        );
        let mut different_whitespace = case.clone();
        different_whitespace.push(b'\n');
        assert_eq!(
            compare(
                &files,
                &different_whitespace,
                &baseline_bytes,
                &baseline_bytes
            ),
            ExitCode::from(EXIT_INVALID_INPUT)
        );
        let mut unknown: serde_json::Value = serde_json::from_slice(&case).unwrap();
        unknown["schema_version"] = serde_json::json!(3);
        assert_eq!(
            compare(
                &files,
                &serde_json::to_vec(&unknown).unwrap(),
                &baseline_bytes,
                &baseline_bytes
            ),
            ExitCode::from(EXIT_INVALID_INPUT)
        );
    }

    #[test]
    fn v2_comparison_validates_both_bindings_before_returning_status() {
        let files = Files::new();
        let case = v2::Fixture::convert_v1(&old()).unwrap().to_json().unwrap();
        let loaded = v2::Fixture::from_json(&case).unwrap();
        let baseline = synthetic(&loaded);
        for (outcome, exit) in [
            (
                v2::Outcome::Unsupported {
                    reason: "test".into(),
                },
                EXIT_UNSUPPORTED,
            ),
            (
                v2::Outcome::TimedOut {
                    reason: "test".into(),
                },
                EXIT_HARNESS_FAILURE,
            ),
            (
                v2::Outcome::Signaled {
                    signal: 11,
                    reason: "test".into(),
                },
                EXIT_HARNESS_FAILURE,
            ),
            (
                v2::Outcome::HarnessError {
                    reason: "test".into(),
                },
                EXIT_HARNESS_FAILURE,
            ),
        ] {
            let mut incomplete = baseline.clone();
            incomplete.outcome = outcome;
            incomplete.snapshot = unavailable("synthetic test");
            let incomplete = incomplete.to_json().unwrap();
            let good = baseline.to_json().unwrap();
            for (left, right) in [(&incomplete, &good), (&good, &incomplete)] {
                assert_eq!(compare(&files, &case, left, right), ExitCode::from(exit));
            }
            for kind in ["digest", "layout"] {
                let mut invalid = baseline.clone();
                if kind == "digest" {
                    invalid.input_sha256 = "0".repeat(64);
                } else if let Observation::Available { value } = &mut invalid.snapshot {
                    value.memory[0].guest_address.0 += 1;
                }
                let invalid = invalid.to_json().unwrap();
                for (left, right) in [(&incomplete, &invalid), (&invalid, &incomplete)] {
                    assert_eq!(
                        compare(&files, &case, left, right),
                        ExitCode::from(EXIT_INVALID_INPUT)
                    );
                }
            }
        }
    }

    #[test]
    fn fs_base_profile_cli_result_contains_observed_base_and_alias_load() {
        let input = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_22a_fs_base_qword_load_alias.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&input.fixture).unwrap();
        let result = execute_fixture_v2(&input, &mut memory);
        result.validate_for(&input).unwrap();
        let json = result.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(
            value["snapshot"]["value"]["state"]["fs_base"],
            "0xffff800000000000"
        );
        assert_eq!(
            value["snapshot"]["value"]["state"]["gpr"][0],
            "0x8877665544332211"
        );
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
    }

    #[test]
    fn x87_fadd_fixture_runner_executes_all_register_sources_and_rejects_bad_tag() {
        fn normal(significand: u64, exponent: u16) -> [u8; 10] {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..].copy_from_slice(&exponent.to_le_bytes());
            bytes
        }

        for source in 0u8..=7 {
            let mut input = v2::Fixture::from_json(include_bytes!(
                "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
            ))
            .unwrap()
            .fixture;
            input.case_id = format!("local_fadd_st0_st{source}");
            input.profile = v2::Profile::LongX87StateV1;
            input.instruction_budget = 1;
            input.initial_state.rip = HexU64(0x4000);
            input.stop_rip = Some(HexU64(0x4002));
            input.expected_exit = v2::ExpectedExit::StopAddress;
            let code = input
                .memory
                .iter_mut()
                .find(|region| region.region_id == "code")
                .unwrap();
            code.guest_address = HexU64(0x4000);
            code.length = 2;
            code.initial_bytes_hex = format!("d8c{source:x}");
            code.comparison_mask_hex = "ffff".into();

            let top = if source == 7 || source == 1 {
                7
            } else {
                (source + 2) & 7
            };
            let mut x87 = od_isa::state::X87State::fixture_seed();
            x87.control_word = 0x037f;
            x87.status_word = (u16::from(top) << 11) | 0x0400;
            x87.tag_word = 0;
            let one = normal(0x8000_0000_0000_0000, 0x3fff);
            x87.registers[usize::from(top)] = one;
            x87.registers[usize::from((top + source) & 7)] = one;
            input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

            let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result.validate_for(&loaded).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "source {source}, TOP {top}: {:?}",
                result.outcome
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(1) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("x87 FADD result must be observable");
            };
            let observed_x87 = value.state.x87.unwrap();
            assert_eq!(
                observed_x87.registers[usize::from(top)],
                "00000000000000800040"
            );
            assert_eq!((observed_x87.status_word.0 >> 11) & 7, u64::from(top));
            assert_eq!(observed_x87.status_word.0 & (1 << 9), 0);
            assert_eq!(observed_x87.instruction_pointer, HexU64(0x4000));
        }

        let mut rejected = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
        ))
        .unwrap()
        .fixture;
        rejected.profile = v2::Profile::LongX87StateV1;
        rejected.instruction_budget = 1;
        rejected.initial_state.rip = HexU64(0x4000);
        rejected.stop_rip = Some(HexU64(0x4002));
        rejected.expected_exit = v2::ExpectedExit::StopAddress;
        let code = rejected
            .memory
            .iter_mut()
            .find(|region| region.region_id == "code")
            .unwrap();
        code.guest_address = HexU64(0x4000);
        code.length = 2;
        code.initial_bytes_hex = "d8c7".into();
        code.comparison_mask_hex = "ffff".into();
        let mut x87 = od_isa::state::X87State::fixture_seed();
        x87.control_word = 0x037f;
        x87.status_word = 0;
        x87.tag_word = 0;
        x87.registers[0] = normal(0x8000_0000_0000_0000, 0x3fff);
        x87.registers[7] = normal(0x8000_0000_0000_0000, 0x3fff);
        x87.tag_word |= 3 << (7 * 2);
        rejected.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));
        let loaded = v2::Fixture::from_json(&rejected.to_json().unwrap()).unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        let Observation::Available { value } = result.snapshot else {
            panic!("rejected x87 state must remain observable");
        };
        assert_eq!(value.state.x87.unwrap(), v2::X87Snapshot::from(&x87));
    }

    #[test]
    fn x87_faddp_fixture_runner_covers_every_index_and_top() {
        fn normal(significand: u64, exponent: u16) -> [u8; 10] {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..].copy_from_slice(&exponent.to_le_bytes());
            bytes
        }

        let one = normal(0x8000_0000_0000_0000, 0x3fff);
        let two = "00000000000000800040";
        for top in 0u8..=7 {
            for destination in 0u8..=7 {
                let old_top = top;
                let physical_destination = top.wrapping_add(destination) & 7;
                let mut input = v2::Fixture::from_json(include_bytes!(
                    "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
                ))
                .unwrap()
                .fixture;
                input.case_id = format!("local_faddp_st{destination}_top{top}");
                input.profile = v2::Profile::LongX87StateV1;
                input.instruction_budget = 1;
                input.initial_state.rip = HexU64(0x5000);
                input.stop_rip = Some(HexU64(0x5002));
                input.expected_exit = v2::ExpectedExit::StopAddress;
                let code = input
                    .memory
                    .iter_mut()
                    .find(|region| region.region_id == "code")
                    .unwrap();
                code.guest_address = HexU64(0x5000);
                code.length = 2;
                code.initial_bytes_hex = format!("dec{destination:x}");
                code.comparison_mask_hex = "ffff".into();
                assert!(
                    od_jit::compile(&[0xde, 0xc0 | destination]).is_err(),
                    "bounded FADDP remains JIT-denied"
                );

                let mut x87 = od_isa::state::X87State::fixture_seed();
                x87.control_word = 0x037f;
                x87.status_word = (u16::from(top) << 11) | 0x4500 | 0x0200;
                x87.tag_word = u16::MAX;
                for physical in 0..8 {
                    x87.registers[physical] = [physical as u8; 10];
                }
                x87.registers[usize::from(old_top)] = one;
                x87.registers[usize::from(physical_destination)] = one;
                x87.set_tag(old_top, od_isa::state::X87Tag::Valid);
                x87.set_tag(physical_destination, od_isa::state::X87Tag::Valid);
                input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

                let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
                let mut memory =
                    od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                result.validate_for(&loaded).unwrap();
                assert!(
                    matches!(result.outcome, v2::Outcome::StopAddress {}),
                    "ST({destination}), TOP={top}: {:?}",
                    result.outcome
                );
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(1) }
                );
                let Observation::Available { value } = result.snapshot else {
                    panic!("x87 FADDP result must be observable");
                };
                let observed = value.state.x87.unwrap();
                let mut expected = x87;
                expected.registers[usize::from(physical_destination)] =
                    normal(0x8000_0000_0000_0000, 0x4000);
                expected.set_tag(old_top, od_isa::state::X87Tag::Empty);
                let new_top = old_top.wrapping_add(1) & 7;
                expected.status_word =
                    (expected.status_word & !((7 << 11) | (1 << 9))) | (u16::from(new_top) << 11);
                expected.instruction_pointer = 0x5000;
                assert_eq!(observed, v2::X87Snapshot::from(&expected));
                assert_eq!(observed.registers[usize::from(physical_destination)], two);
            }
        }
    }

    #[test]
    fn x87_fadd_large_gap_literal_fixture_rounds_and_stays_jit_denied() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30df_fadd_st0_st1_gap65_up.case.json"
        );
        let loaded = v2::Fixture::from_json(bytes).unwrap();
        assert_eq!(
            loaded.fixture.initial_state.x87.as_ref().unwrap().registers[0],
            "0000000000000080be3f",
            "fixture carries the literal 2^-65 RHS"
        );
        assert!(od_jit::compile(&[0xd8, 0xc1]).is_err());
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        let Observation::Available { value } = result.snapshot else {
            panic!("large-gap FADD result must be observable");
        };
        let mut expected = loaded.fixture.initial_state.x87.unwrap();
        expected.registers[7] = "0000000000010080ff3f".into();
        expected.status_word = HexU64(0x3a20);
        expected.instruction_pointer = HexU64(0x100000);
        assert_eq!(value.state.x87.unwrap(), expected);
    }

    #[test]
    fn x87_fsub_large_gap_literal_fixture_rounds_and_stays_jit_denied() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30di_fsub_st0_st1_gap65_up.case.json"
        );
        let loaded = v2::Fixture::from_json(bytes).unwrap();
        assert_eq!(
            loaded.fixture.initial_state.x87.as_ref().unwrap().registers[0],
            "0000000000000080be3f",
            "fixture carries the literal 2^-65 RHS"
        );
        assert!(od_jit::compile(&[0xd8, 0xe1]).is_err());
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        let Observation::Available { value } = result.snapshot else {
            panic!("large-gap FSUB result must be observable");
        };
        let mut expected = loaded.fixture.initial_state.x87.unwrap();
        expected.registers[7] = "0000000000000080ff3f".into();
        expected.status_word = HexU64(0x3a20);
        expected.instruction_pointer = HexU64(0x100000);
        assert_eq!(value.state.x87.unwrap(), expected);
    }

    #[test]
    fn x87_reverse_destination_fsub_large_gap_literal_fixture_rounds_and_stays_jit_denied() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30dk_fsub_sti_st0_gap65_up.case.json"
        );
        let loaded = v2::Fixture::from_json(bytes).unwrap();
        assert_eq!(
            loaded.fixture.initial_state.x87.as_ref().unwrap().registers[7],
            "0000000000000080be3f",
            "fixture carries the literal 2^-65 ST(0) operand"
        );
        assert!(od_jit::compile(&[0xdc, 0xe9]).is_err());
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        let Observation::Available { value } = result.snapshot else {
            panic!("large-gap reverse-destination FSUB result must be observable");
        };
        let mut expected = loaded.fixture.initial_state.x87.unwrap();
        expected.registers[0] = "0000000000000080ff3f".into();
        expected.status_word = HexU64(0x3a20);
        expected.instruction_pointer = HexU64(0x100000);
        assert_eq!(value.state.x87.unwrap(), expected);
    }

    #[test]
    fn x87_fsubr_large_gap_literal_fixture_rounds_and_stays_jit_denied() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30dj_fsubr_st0_st1_gap65_up.case.json"
        );
        let loaded = v2::Fixture::from_json(bytes).unwrap();
        assert_eq!(
            loaded.fixture.initial_state.x87.as_ref().unwrap().registers[0],
            "0000000000000080be3f",
            "fixture carries the literal 2^-65 ST(1) operand"
        );
        assert!(od_jit::compile(&[0xd8, 0xe9]).is_err());
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        let Observation::Available { value } = result.snapshot else {
            panic!("large-gap FSUBR result must be observable");
        };
        let mut expected = loaded.fixture.initial_state.x87.unwrap();
        expected.registers[7] = "00f8fffffffffffffebf".into();
        expected.status_word = HexU64(0x3820);
        expected.instruction_pointer = HexU64(0x100000);
        assert_eq!(value.state.x87.unwrap(), expected);
    }

    #[test]
    fn x87_faddp_fixture_runner_records_rounded_pe_and_pop_state() {
        fn normal(significand: u64, exponent: u16) -> [u8; 10] {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..].copy_from_slice(&exponent.to_le_bytes());
            bytes
        }

        let mut input = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
        ))
        .unwrap()
        .fixture;
        input.case_id = "local_faddp_gap64_inexact_top_wrap".into();
        input.profile = v2::Profile::LongX87StateV1;
        input.instruction_budget = 1;
        input.initial_state.rip = HexU64(0x5000);
        input.stop_rip = Some(HexU64(0x5002));
        input.expected_exit = v2::ExpectedExit::StopAddress;
        let code = input
            .memory
            .iter_mut()
            .find(|region| region.region_id == "code")
            .unwrap();
        code.guest_address = HexU64(0x5000);
        code.length = 2;
        code.initial_bytes_hex = "dec1".into();
        code.comparison_mask_hex = "ffff".into();

        let mut x87 = od_isa::state::X87State::fixture_seed();
        x87.control_word = 0x037f;
        x87.status_word = (7 << 11) | (1 << 9);
        x87.tag_word = u16::MAX;
        x87.registers[0] = normal(0x8000_0000_0000_0000, 0x3fff);
        x87.registers[7] = normal(0x8000_0000_0000_0000, 0x3fbf);
        x87.set_tag(0, od_isa::state::X87Tag::Valid);
        x87.set_tag(7, od_isa::state::X87Tag::Valid);
        input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

        assert!(od_jit::compile(&[0xde, 0xc1]).is_err());
        let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("rounded FADDP fixture snapshot must be observable");
        };
        let mut expected = x87;
        expected.set_tag(7, od_isa::state::X87Tag::Empty);
        expected.status_word = 1 << 5;
        expected.instruction_pointer = 0x5000;
        assert_eq!(value.state.x87.unwrap(), v2::X87Snapshot::from(&expected));
    }

    #[test]
    fn x87_fmulp_fixture_runner_covers_every_index_top_and_square_alias() {
        fn normal(significand: u64, exponent: u16) -> [u8; 10] {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..].copy_from_slice(&exponent.to_le_bytes());
            bytes
        }

        let one_and_half = normal(0xc000_0000_0000_0000, 0x3fff);
        let two = normal(0x8000_0000_0000_0000, 0x4000);
        let three = normal(0xc000_0000_0000_0000, 0x4000);
        let two_and_quarter = normal(0x9000_0000_0000_0000, 0x4000);
        for top in 0u8..=7 {
            for destination in 0u8..=7 {
                let old_top = usize::from(top);
                let physical_destination = usize::from((top + destination) & 7);
                let mut input = v2::Fixture::from_json(include_bytes!(
                    "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
                ))
                .unwrap()
                .fixture;
                input.case_id = format!("local_fmulp_st{destination}_top{top}");
                input.profile = v2::Profile::LongX87StateV1;
                input.instruction_budget = 1;
                input.initial_state.rip = HexU64(0x5300);
                input.stop_rip = Some(HexU64(0x5302));
                input.expected_exit = v2::ExpectedExit::StopAddress;
                let code = input
                    .memory
                    .iter_mut()
                    .find(|region| region.region_id == "code")
                    .unwrap();
                code.guest_address = HexU64(0x5300);
                code.length = 2;
                code.initial_bytes_hex = format!("de{:x}", 0xc8 | destination);
                code.comparison_mask_hex = "ffff".into();

                let mut x87 = od_isa::state::X87State::fixture_seed();
                x87.control_word = 0x037f;
                x87.status_word = (u16::from(top) << 11) | 0x4700 | (1 << 9);
                x87.tag_word = u16::MAX;
                for physical in 0..8 {
                    x87.registers[physical] = [0x20 + physical as u8; 10];
                }
                x87.registers[old_top] = one_and_half;
                x87.set_tag(top, od_isa::state::X87Tag::Valid);
                if destination != 0 {
                    x87.registers[physical_destination] = two;
                    x87.set_tag(physical_destination as u8, od_isa::state::X87Tag::Valid);
                }
                x87.instruction_pointer = 0x1234;
                x87.data_pointer = 0x5678;
                x87.last_opcode = 0x05aa;
                input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

                let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
                let mut memory =
                    od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                result.validate_for(&loaded).unwrap();
                assert!(
                    matches!(result.outcome, v2::Outcome::StopAddress {}),
                    "ST({destination}), TOP={top}: {:?}",
                    result.outcome
                );
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(1) }
                );
                let Observation::Available { value } = result.snapshot else {
                    panic!("x87 FMULP result must be observable");
                };
                let observed = value.state.x87.unwrap();
                let mut expected = x87;
                expected.registers[physical_destination] = if destination == 0 {
                    two_and_quarter
                } else {
                    three
                };
                expected.set_tag(top, od_isa::state::X87Tag::Empty);
                let new_top = top.wrapping_add(1) & 7;
                expected.status_word =
                    (expected.status_word & !((7 << 11) | (1 << 9))) | (u16::from(new_top) << 11);
                expected.instruction_pointer = 0x5300;
                assert_eq!(observed, v2::X87Snapshot::from(&expected));
            }
        }

        // The fixture schema admits FCW-rounded products. This former
        // exact-only rejection now commits the rounded square before pop.
        let mut input = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
        ))
        .unwrap()
        .fixture;
        input.case_id = "local_fmulp_i0_inexact_rounded_square".into();
        input.profile = v2::Profile::LongX87StateV1;
        input.instruction_budget = 1;
        input.initial_state.rip = HexU64(0x5400);
        input.stop_rip = Some(HexU64(0x5402));
        input.expected_exit = v2::ExpectedExit::StopAddress;
        let code = input
            .memory
            .iter_mut()
            .find(|region| region.region_id == "code")
            .unwrap();
        code.guest_address = HexU64(0x5400);
        code.length = 2;
        code.initial_bytes_hex = "dec8".into();
        code.comparison_mask_hex = "ffff".into();
        let mut x87 = od_isa::state::X87State::fixture_seed();
        x87.control_word = 0x037f;
        x87.status_word = 0;
        x87.tag_word = 0xfff0;
        x87.registers[0] = normal(0x8000_0000_0000_0001, 0x3fff);
        x87.set_tag(0, od_isa::state::X87Tag::Valid);
        input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));
        let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("x87 FMULP square result must be observable");
        };
        let mut expected = x87;
        expected.registers[0] = normal(0x8000_0000_0000_0002, 0x3fff);
        expected.set_tag(0, od_isa::state::X87Tag::Empty);
        expected.status_word = (1 << 11) | (1 << 5);
        expected.instruction_pointer = 0x5400;
        assert_eq!(value.state.x87.unwrap(), v2::X87Snapshot::from(&expected));
    }

    #[test]
    fn x87_fsubrp_fixture_runner_covers_every_index_top_and_alias_rejection() {
        let normal = |significand: u64, exponent: u16| {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..].copy_from_slice(&exponent.to_le_bytes());
            bytes
        };
        let one = normal(0x8000_0000_0000_0000, 0x3fff);
        let one_and_half = normal(0xc000_0000_0000_0000, 0x3fff);
        let half = normal(0x8000_0000_0000_0000, 0x3ffe);
        for top in 0u8..8 {
            for destination in 1u8..8 {
                let old_top = usize::from(top);
                let physical_destination = usize::from((top + destination) & 7);
                let mut input = v2::Fixture::from_json(include_bytes!(
                    "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
                ))
                .unwrap()
                .fixture;
                input.case_id = format!("local_fsubrp_st{destination}_top{top}");
                input.profile = v2::Profile::LongX87StateV1;
                input.instruction_budget = 1;
                input.initial_state.rip = HexU64(0x7100);
                input.stop_rip = Some(HexU64(0x7102));
                input.expected_exit = v2::ExpectedExit::StopAddress;
                let code = input
                    .memory
                    .iter_mut()
                    .find(|region| region.region_id == "code")
                    .unwrap();
                code.guest_address = HexU64(0x7100);
                code.length = 2;
                code.initial_bytes_hex = format!("dee{destination:x}");
                code.comparison_mask_hex = "ffff".into();

                let mut x87 = od_isa::state::X87State::fixture_seed();
                x87.control_word = 0x037f;
                x87.status_word = (u16::from(top) << 11) | 0x4700 | (1 << 9);
                x87.tag_word =
                    u16::MAX & !(3 << (old_top * 2)) & !(3 << (physical_destination * 2));
                for physical in 0..8 {
                    x87.registers[physical] = [physical as u8; 10];
                }
                x87.registers[old_top] = one_and_half;
                x87.registers[physical_destination] = one;
                x87.instruction_pointer = 0x1234;
                x87.data_pointer = 0x5678;
                x87.last_opcode = 0x05aa;
                input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

                let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
                let mut memory =
                    od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                result.validate_for(&loaded).unwrap();
                assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(1) }
                );
                let Observation::Available { value } = result.snapshot else {
                    panic!("x87 FSUBRP result must be observable");
                };
                let observed = value.state.x87.unwrap();
                let mut expected = x87;
                expected.registers[physical_destination] = half;
                expected.set_tag(top, od_isa::state::X87Tag::Empty);
                let new_top = top.wrapping_add(1) & 7;
                expected.status_word =
                    (expected.status_word & !((7 << 11) | (1 << 9))) | (u16::from(new_top) << 11);
                expected.instruction_pointer = 0x7100;
                assert_eq!(observed, v2::X87Snapshot::from(&expected));
            }
        }

        for top in 0u8..8 {
            let mut input = v2::Fixture::from_json(include_bytes!(
                "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
            ))
            .unwrap()
            .fixture;
            input.case_id = format!("local_fsubrp_alias_top{top}");
            input.profile = v2::Profile::LongX87StateV1;
            input.instruction_budget = 1;
            input.initial_state.rip = HexU64(0x7200);
            input.stop_rip = None;
            input.expected_exit = v2::ExpectedExit::Unsupported;
            let code = input
                .memory
                .iter_mut()
                .find(|region| region.region_id == "code")
                .unwrap();
            code.guest_address = HexU64(0x7200);
            code.length = 2;
            code.initial_bytes_hex = "dee0".into();
            code.comparison_mask_hex = "ffff".into();
            let mut x87 = od_isa::state::X87State::fixture_seed();
            x87.control_word = 0x037f;
            x87.status_word = (u16::from(top) << 11) | 0x0200;
            x87.tag_word = u16::MAX & !(3 << (usize::from(top) * 2));
            x87.registers[usize::from(top)] = one;
            input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));
            let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result.validate_for(&loaded).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(0) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("unsupported x87 alias remains observable");
            };
            assert_eq!(value.state, loaded.fixture.initial_state);
        }
    }

    #[test]
    fn x87_fdivp_fixture_runner_covers_every_index_top_and_precision_rounding() {
        fn normal(significand: u64, exponent: u16, negative: bool) -> [u8; 10] {
            let mut bytes = [0; 10];
            bytes[..8].copy_from_slice(&significand.to_le_bytes());
            bytes[8..]
                .copy_from_slice(&(exponent | if negative { 0x8000 } else { 0 }).to_le_bytes());
            bytes
        }
        let fifteen = normal(0xf000_0000_0000_0000, 0x4002, false);
        let three = normal(0xc000_0000_0000_0000, 0x4000, false);
        let five = normal(0xa000_0000_0000_0000, 0x4001, false);
        let one = normal(0x8000_0000_0000_0000, 0x3fff, false);

        for top in 0u8..8 {
            for destination in 0u8..8 {
                let old_top = usize::from(top);
                let physical_destination = usize::from((top + destination) & 7);
                let mut input = v2::Fixture::from_json(include_bytes!(
                    "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
                ))
                .unwrap()
                .fixture;
                input.case_id = format!("local_fdivp_st{destination}_top{top}");
                input.profile = v2::Profile::LongX87StateV1;
                input.instruction_budget = 1;
                input.initial_state.rip = HexU64(0x5500);
                input.stop_rip = Some(HexU64(0x5502));
                input.expected_exit = v2::ExpectedExit::StopAddress;
                let code = input
                    .memory
                    .iter_mut()
                    .find(|region| region.region_id == "code")
                    .unwrap();
                code.guest_address = HexU64(0x5500);
                code.length = 2;
                code.initial_bytes_hex = format!("de{:x}", 0xf8 | destination);
                code.comparison_mask_hex = "ffff".into();

                let mut x87 = od_isa::state::X87State::fixture_seed();
                x87.control_word = 0x037f;
                x87.status_word = (u16::from(top) << 11) | 0x4700 | (1 << 9);
                x87.tag_word = u16::MAX;
                for physical in 0..8 {
                    x87.registers[physical] = [0x30 + physical as u8; 10];
                }
                if destination == 0 {
                    x87.registers[old_top] = normal(0xd123_4567_89ab_cdef, 0x4000, top & 1 != 0);
                } else {
                    x87.registers[physical_destination] = fifteen;
                    x87.set_tag((top + destination) & 7, od_isa::state::X87Tag::Valid);
                    x87.registers[old_top] = three;
                }
                x87.set_tag(top, od_isa::state::X87Tag::Valid);
                x87.instruction_pointer = 0x1234;
                x87.data_pointer = 0x5678;
                x87.last_opcode = 0x05aa;
                input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

                let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
                let mut memory =
                    od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                result.validate_for(&loaded).unwrap();
                assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(1) }
                );
                let Observation::Available { value } = result.snapshot else {
                    panic!("x87 FDIVP result must be observable");
                };
                let observed = value.state.x87.unwrap();
                let mut expected = x87;
                expected.registers[physical_destination] =
                    if destination == 0 { one } else { five };
                expected.set_tag(top, od_isa::state::X87Tag::Empty);
                let new_top = top.wrapping_add(1) & 7;
                expected.status_word =
                    (expected.status_word & !((7 << 11) | (1 << 9))) | (u16::from(new_top) << 11);
                expected.instruction_pointer = 0x5500;
                assert_eq!(observed, v2::X87Snapshot::from(&expected));
            }
        }

        const FCWS: [u16; 12] = [
            0x007f, 0x047f, 0x087f, 0x0c7f, 0x027f, 0x067f, 0x0a7f, 0x0e7f, 0x037f, 0x077f, 0x0b7f,
            0x0f7f,
        ];
        const ONE_THIRD: [[u64; 4]; 3] = [
            [
                0xaaaa_ab00_0000_0000,
                0xaaaa_aa00_0000_0000,
                0xaaaa_ab00_0000_0000,
                0xaaaa_aa00_0000_0000,
            ],
            [
                0xaaaa_aaaa_aaaa_a800,
                0xaaaa_aaaa_aaaa_a800,
                0xaaaa_aaaa_aaaab000,
                0xaaaa_aaaa_aaaa_a800,
            ],
            [
                0xaaaa_aaaa_aaaa_aaab,
                0xaaaa_aaaa_aaaa_aaaa,
                0xaaaa_aaaa_aaaa_aaab,
                0xaaaa_aaaa_aaaa_aaaa,
            ],
        ];
        for control_word in FCWS {
            let precision_index = match control_word & 0x0300 {
                0x0000 => 0,
                0x0200 => 1,
                _ => 2,
            };
            let rounding_index = match control_word & 0x0c00 {
                0x0000 => 0,
                0x0400 => 3,
                0x0800 => 2,
                _ => 1,
            };
            let mode_index = match rounding_index {
                3 => 2, // Negative result: toward negative rounds the magnitude up.
                2 => 1, // Negative result: toward positive rounds the magnitude down.
                other => other,
            };
            let significand = ONE_THIRD[precision_index][mode_index];
            let unincremented = match precision_index {
                0 => 0xaaaa_aa00_0000_0000,
                1 => 0xaaaa_aaaa_aaaa_a800,
                _ => 0xaaaa_aaaa_aaaa_aaaa,
            };
            let incremented = significand > unincremented;
            let mut input = v2::Fixture::from_json(include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_30dd_fdivp_pc24_negative_one_third_pop.case.json"
            ))
            .unwrap()
            .fixture;
            input.case_id = format!("local_fdivp_pc24_negative_one_third_{control_word:04x}");
            input.initial_state.x87.as_mut().unwrap().control_word =
                HexU64(u64::from(control_word));
            let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result.validate_for(&loaded).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(1) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("inexact FDIVP state must remain observable");
            };
            let mut expected = loaded.fixture.initial_state.clone();
            expected.rip = loaded.fixture.stop_rip.unwrap();
            let mut expected_x87 = expected.x87.clone().unwrap();
            expected_x87.registers[0] = normal(significand, 0x3ffd, true)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            expected_x87.tag_word = HexU64(0xfffc);
            expected_x87.status_word = HexU64(
                (0x3020 & !((7 << 11) | (1 << 5) | (1 << 9)))
                    | (7 << 11)
                    | (1 << 5)
                    | (u64::from(incremented) << 9),
            );
            expected_x87.instruction_pointer = loaded.fixture.initial_state.rip;
            expected.x87 = Some(expected_x87);
            assert_eq!(
                value.state, expected,
                "complete state FCW={control_word:04x}"
            );
        }

        let mut input = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
        ))
        .unwrap()
        .fixture;
        input.case_id = "local_fdivp_invalid_environment_rejection".into();
        input.profile = v2::Profile::LongX87StateV1;
        input.instruction_budget = 1;
        input.initial_state.rip = HexU64(0x5600);
        input.stop_rip = None;
        input.expected_exit = v2::ExpectedExit::Unsupported;
        let code = input
            .memory
            .iter_mut()
            .find(|region| region.region_id == "code")
            .unwrap();
        code.guest_address = HexU64(0x5600);
        code.length = 2;
        code.initial_bytes_hex = "def9".into();
        code.comparison_mask_hex = "ffff".into();
        let mut x87 = od_isa::state::X87State::fixture_seed();
        x87.control_word = 0x037e;
        x87.status_word = 0;
        x87.tag_word = 0xfff0;
        x87.registers[0] = normal(0xc000_0000_0000_0000, 0x4000, false);
        x87.registers[1] = normal(0x8000_0000_0000_0000, 0x3fff, false);
        input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));
        let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let result = execute_fixture_v2(&loaded, &mut memory);
        result.validate_for(&loaded).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("inexact FDIVP state must remain observable");
        };
        assert_eq!(value.state, loaded.fixture.initial_state);

        for (case_id, overflow, selector_only_refusal) in
            [("overflow", true, false), ("selector", false, true)]
        {
            let mut input = v2::Fixture::from_json(include_bytes!(
                "../../../tests/fixtures/x86/stage2/mov_load_add_store.case.json"
            ))
            .unwrap()
            .fixture;
            input.case_id = format!("local_fdivp_{case_id}_preflight_refusal");
            input.profile = v2::Profile::LongX87StateV1;
            input.instruction_budget = 1;
            input.initial_state.rip = HexU64(0x5600);
            input.stop_rip = None;
            input.expected_exit = v2::ExpectedExit::Unsupported;
            let code = input
                .memory
                .iter_mut()
                .find(|region| region.region_id == "code")
                .unwrap();
            code.guest_address = HexU64(0x5600);
            code.length = 2;
            code.initial_bytes_hex = "def9".into();
            code.comparison_mask_hex = "ffff".into();

            let mut x87 = od_isa::state::X87State::fixture_seed();
            x87.control_word = 0x037f;
            x87.status_word = 0;
            x87.tag_word = 0xfff0;
            if overflow {
                x87.registers[0] = normal(0x8000_0000_0000_0000, 0x3ffe, false);
                x87.registers[1] = normal(0x8000_0000_0000_0000, 0x7ffe, false);
            } else {
                x87.registers[0] = three;
                x87.registers[1] = fifteen;
            }
            if selector_only_refusal {
                input.profile = v2::Profile::LongX87SelectorsStateV1;
                x87.instruction_selector = Some(0x33);
                x87.data_selector = Some(0x2b);
                input.initial_state.sse = Some(v2::SseSnapshot::from(&od_isa::state::SseState {
                    xmm: [[0; 16]; 16],
                    ymm_hi: [[0; 16]; 16],
                    mxcsr: 0x1f80,
                }));
            }
            input.initial_state.x87 = Some(v2::X87Snapshot::from(&x87));

            let loaded = v2::Fixture::from_json(&input.to_json().unwrap()).unwrap();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result.validate_for(&loaded).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(0) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("FDIVP refusal state must remain observable");
            };
            assert_eq!(value.state, loaded.fixture.initial_state, "{case_id}");
        }
    }

    #[test]
    fn x87_fucom_literal_fixtures_run_success_and_atomic_rhs_rejection() {
        let success = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ag_fucom_equal_fnstsw.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&success.fixture).unwrap();
        let result = execute_fixture_v2(&success, &mut memory);
        result.validate_for(&success).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOM literal success fixture must be observable");
        };
        let before = success.fixture.initial_state.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(after.status_word, HexU64(0x4000));
        assert_eq!(after.tag_word, before.tag_word);
        assert_eq!(after.registers, before.registers);
        assert_eq!(value.state.gpr[0].get() & 0xffff, 0x4000);

        let rejected = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ag_fucom_invalid_rhs_tag.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&rejected.fixture).unwrap();
        let result = execute_fixture_v2(&rejected, &mut memory);
        result.validate_for(&rejected).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOM rejected fixture must preserve an observable state");
        };
        assert_eq!(value.state, rejected.fixture.initial_state);
    }

    #[test]
    fn x87_fucomp_literal_fixtures_run_compare_pop_and_atomic_rejection() {
        let success = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ah_fucomp_equal_fnstsw.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&success.fixture).unwrap();
        let result = execute_fixture_v2(&success, &mut memory);
        result.validate_for(&success).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOMP literal success fixture must be observable");
        };
        let before = success.fixture.initial_state.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(after.status_word, HexU64(0x4800));
        assert_eq!(after.tag_word, HexU64(0xfff3));
        assert_eq!(after.registers, before.registers);
        assert_eq!(value.state.gpr[0].get() & 0xffff, 0x4800);

        let rejected = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ah_fucomp_invalid_rhs_tag.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&rejected.fixture).unwrap();
        let result = execute_fixture_v2(&rejected, &mut memory);
        result.validate_for(&rejected).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOMP rejected fixture must preserve an observable state");
        };
        assert_eq!(value.state, rejected.fixture.initial_state);
    }

    #[test]
    fn x87_fucompp_literal_fixtures_run_compare_double_pop_and_atomic_rejection() {
        let success = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ai_fucompp_equal_fnstsw.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&success.fixture).unwrap();
        let result = execute_fixture_v2(&success, &mut memory);
        result.validate_for(&success).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOMPP literal success fixture must be observable");
        };
        let before = success.fixture.initial_state.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(after.status_word, HexU64(0x5000));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, before.registers);
        assert_eq!(value.state.gpr[0].get() & 0xffff, 0x5000);

        let rejected = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_30ai_fucompp_invalid_rhs_tag.case.json"
        ))
        .unwrap();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&rejected.fixture).unwrap();
        let result = execute_fixture_v2(&rejected, &mut memory);
        result.validate_for(&rejected).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("FUCOMPP rejected fixture must preserve an observable state");
        };
        assert_eq!(value.state, rejected.fixture.initial_state);
    }

    #[test]
    fn fistp_m32int_literal_fixtures_store_and_reject_without_commit() {
        for (name, bytes, expected_rax) in [
            (
                "s2_31b_fistp_m32int_success.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31b_fistp_m32int_success.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0001,
            ),
            (
                "s2_31b_fistp_m32int_fnstsw.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31b_fistp_m32int_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_4f20,
            ),
            (
                "s2_31c_fist_m32int_success.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_success.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0001,
            ),
            (
                "s2_31c_fist_m32int_fnstsw.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_4720,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(if name.contains("fnstsw") { 2 } else { 1 })
                },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} must have an observable state");
            };
            let before = fixture.fixture.initial_state.x87.as_ref().unwrap();
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let is_fist = name.contains("31c");
            let expected_fsw = if is_fist { 0x4720 } else { 0x4f20 };
            let expected_tags = if is_fist { 0xfffc } else { 0xffff };
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word, HexU64(expected_tags), "{name}");
            assert_eq!(after.registers, before.registers, "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x100000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x300001), "{name}");
            let left = memory
                .snapshot()
                .into_iter()
                .find(|r| r.region_id == "data_left")
                .unwrap();
            let right = memory
                .snapshot()
                .into_iter()
                .find(|r| r.region_id == "data_right")
                .unwrap();
            assert_eq!(left.bytes_hex, "02", "{name}");
            assert_eq!(right.bytes_hex, "000000eeff11223344556677889900", "{name}");
        }

        for (name, bytes) in [
            (
                "s2_31b_fistp_m32int_invalid_tag.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31b_fistp_m32int_invalid_tag.case.json"
                )
                .as_slice(),
            ),
            (
                "s2_31c_fist_m32int_invalid_tag.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_invalid_tag.case.json"
                )
                .as_slice(),
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let initial_memory = memory.snapshot();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::Unsupported { .. }),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(0) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} must have an observable state");
            };
            assert_eq!(value.state, fixture.fixture.initial_state, "{name}");
            assert_eq!(memory.snapshot(), initial_memory, "{name}");
        }

        for (name, bytes, expected_fsw, expected_tag) in [
            (
                "s2_31b_fistp_m32int_overflow.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31b_fistp_m32int_overflow.case.json"
                )
                .as_slice(),
                0x0801,
                0xffff,
            ),
            (
                "s2_31c_fist_m32int_overflow.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_overflow.case.json"
                )
                .as_slice(),
                0x0001,
                0xfffc,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let before = fixture.fixture.initial_state.x87.as_ref().unwrap();
            let before_registers = before.registers.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(1) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} must have an observable state");
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(after.registers, before_registers, "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            let regions = memory.snapshot();
            assert_eq!(
                regions
                    .iter()
                    .find(|region| region.region_id == "data")
                    .unwrap()
                    .bytes_hex,
                "00000080eeff11223344556677889900",
                "{name}"
            );
        }

        let mut nearby_form: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_success.case.json"
        ))
        .unwrap();
        nearby_form["memory"][0]["initial_bytes_hex"] = serde_json::Value::String("db11".into());
        assert!(
            v2::Fixture::from_json(&serde_json::to_vec(&nearby_form).unwrap()).is_err(),
            "the literal schema must reject nearby DB ModR/M forms"
        );

        let mut exact_min_must_execute: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31c_fist_m32int_success.case.json"
        ))
        .unwrap();
        exact_min_must_execute["initial_state"]["x87"]["registers"][0] =
            serde_json::Value::String("00000000000000801ec0".into());
        exact_min_must_execute["stop_rip"] = serde_json::Value::Null;
        exact_min_must_execute["expected_exit"] = serde_json::Value::String("unsupported".into());
        assert!(
            v2::Fixture::from_json(&serde_json::to_vec(&exact_min_must_execute).unwrap()).is_err(),
            "the schema must not classify exact negative 2^31 as an overflow rejection"
        );
    }

    #[test]
    fn fistp_m16int_positive_overflow_fixture_stores_indefinite_and_observes_ie() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ck_fistp_m16int_positive_overflow_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ck overflow fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ck overflow fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d01));
        assert_eq!(after.status_word, HexU64(0x4d01));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "80ccddeeff11223344556677889900"
        );
    }

    #[test]
    fn s2_31da_fistp_m16_unnormal_fixture_stores_word_indefinite_and_pops() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31da_fistp_m16int_negative_unnormal.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31da fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31da code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31da snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "aa"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "0080ddeeff11223344556677889900aa"
        );
    }

    #[test]
    fn s2_31db_fistp_m64_unnormal_fixture_stores_qword_indefinite_and_pops() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31db_fistp_m64int_negative_unnormal.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31db fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31db code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31db snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "aa"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000008044556677889900aa"
        );
    }

    #[test]
    fn fistp_after_subnormal_load_preserves_de_and_observes_fnstsw() {
        for (name, bytes, expected_right, expected_rip) in [
            (
                "S2-31cm m32 loaded negative max subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cm_fistp_m32int_loaded_max_subnormal_fnstsw.case.json").as_slice(),
                "ffffffeeff11223344556677889900",
                0x0010_0004,
            ),
            (
                "S2-31cm m64 loaded negative max subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cm_fistp_m64int_loaded_max_subnormal_fnstsw.case.json").as_slice(),
                "ffffffffffffff3344556677889900",
                0x0010_0004,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(2) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let after = value.state.x87.as_ref().unwrap();
            let expected_fsw = 0x4f22;
            assert_eq!(value.state.gpr[0], HexU64(0x0030_0000 | expected_fsw), "{name}");
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.status_word.0 & 0x3800, 0x0800, "{name}");
            assert_eq!(after.tag_word, HexU64(0xffff), "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            assert_eq!(value.state.rip, HexU64(expected_rip), "{name}");
            let regions = memory.snapshot();
            assert_eq!(
                regions.iter().find(|region| region.region_id == "data_left").unwrap().bytes_hex,
                "ff",
                "{name}"
            );
            assert_eq!(
                regions.iter().find(|region| region.region_id == "data_right").unwrap().bytes_hex,
                expected_right,
                "{name}"
            );
        }
    }

    #[test]
    fn bounded_integer_stores_admit_sticky_ue_and_observe_fnstsw() {
        for (name, bytes, expected_right) in [
            (
                "S2-31cn m32 sticky UE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cn_fistp_m32int_sticky_ue_fnstsw.case.json").as_slice(),
                "000000eeff11223344556677889900",
            ),
            (
                "S2-31cn m64 sticky UE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cn_fistp_m64int_sticky_ue_fnstsw.case.json").as_slice(),
                "000000000000003344556677889900",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(2) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(value.state.gpr[0], HexU64(0x0030_4d30), "{name}");
            assert_eq!(after.status_word, HexU64(0x4d30), "{name}");
            assert_eq!(after.tag_word, HexU64(0xffff), "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            let regions = memory.snapshot();
            assert_eq!(
                regions.iter().find(|region| region.region_id == "data_left").unwrap().bytes_hex,
                "00",
                "{name}"
            );
            assert_eq!(
                regions.iter().find(|region| region.region_id == "data_right").unwrap().bytes_hex,
                expected_right,
                "{name}"
            );
        }
    }

    #[test]
    fn bounded_integer_stores_preserve_sticky_oe_and_observe_fnstsw() {
        for (name, bytes, expected_right) in [
            (
                "S2-31co m32 sticky OE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31co_fistp_m32int_sticky_oe_fnstsw.case.json").as_slice(),
                "000000eeff11223344556677889900",
            ),
            (
                "S2-31co m64 sticky OE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31co_fistp_m64int_sticky_oe_fnstsw.case.json").as_slice(),
                "000000000000003344556677889900",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(result.instructions_executed, Observation::Available { value: HexU64(2) }, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(value.state.gpr[0], HexU64(0x0030_4d28), "{name}");
            assert_eq!(after.status_word, HexU64(0x4d28), "{name}");
            assert_eq!(after.tag_word, HexU64(0xffff), "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            let regions = memory.snapshot();
            assert_eq!(regions.iter().find(|region| region.region_id == "data_left").unwrap().bytes_hex, "00", "{name}");
            assert_eq!(regions.iter().find(|region| region.region_id == "data_right").unwrap().bytes_hex, expected_right, "{name}");
        }
    }

    #[test]
    fn bounded_integer_stores_preserve_sticky_ze_and_observe_fnstsw() {
        for (name, bytes, expected_right) in [
            (
                "S2-31cp m32 sticky ZE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cp_fistp_m32int_sticky_ze_fnstsw.case.json").as_slice(),
                "000000eeff11223344556677889900",
            ),
            (
                "S2-31cp m64 sticky ZE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31cp_fistp_m64int_sticky_ze_fnstsw.case.json").as_slice(),
                "000000000000003344556677889900",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(result.instructions_executed, Observation::Available { value: HexU64(2) }, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(value.state.gpr[0], HexU64(0x0030_4d24), "{name}");
            assert_eq!(after.status_word, HexU64(0x4d24), "{name}");
            assert_eq!(after.tag_word, HexU64(0xffff), "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            let regions = memory.snapshot();
            assert_eq!(regions.iter().find(|region| region.region_id == "data_left").unwrap().bytes_hex, "00", "{name}");
            assert_eq!(regions.iter().find(|region| region.region_id == "data_right").unwrap().bytes_hex, expected_right, "{name}");
        }
    }

    #[test]
    fn fist_m16int_positive_roundback_fixture_preserves_in_range_result_and_observes_pe() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ck_fist_m16int_positive_roundback_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ck roundback fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ck roundback fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4520));
        assert_eq!(after.status_word, HexU64(0x4520));
        assert_eq!(after.tag_word, HexU64(0xfffc));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "ff"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "7fccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fist_m16int_previous_overflow_fixtures_now_store_integer_indefinite() {
        for (name, bytes, expected_fsw, expected_tag) in [
            (
                "s2_31d_fistp_m16int_overflow.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31d_fistp_m16int_overflow.case.json"
                )
                .as_slice(),
                0x4d01,
                0xffff,
            ),
            (
                "s2_31e_fist_m16int_overflow.case.json",
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31e_fist_m16int_overflow.case.json"
                )
                .as_slice(),
                0x4501,
                0xfffc,
            ),
            (
                "s2_31d_fistp_m16int_invalid_exponent.case.json",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31d_fistp_m16int_invalid_exponent.case.json").as_slice(),
                0x4d01,
                0xffff,
            ),
            (
                "s2_31e_fist_m16int_invalid_exponent.case.json",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31e_fist_m16int_invalid_exponent.case.json").as_slice(),
                0x4501,
                0xfffc,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} schema: {error}"));
            let initial_x87 = fixture.fixture.initial_state.x87.as_ref().unwrap();
            let initial_registers = initial_x87.registers.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(1) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(after.registers, initial_registers, "{name}");
            assert_eq!(after.data_pointer, HexU64(0x0030_0001), "{name}");
            let regions = memory.snapshot();
            assert_eq!(
                regions
                    .iter()
                    .find(|r| r.region_id == "data_left")
                    .unwrap()
                    .bytes_hex,
                "00",
                "{name}"
            );
            assert_eq!(
                regions
                    .iter()
                    .find(|r| r.region_id == "data_right")
                    .unwrap()
                    .bytes_hex,
                "80ccddeeff11223344556677889900",
                "{name}"
            );
        }
    }

    #[test]
    fn fist_m32int_signed_zero_cli_fixtures_store_zero_and_observe_status() {
        for (name, bytes, expected_rax, expected_fsw, expected_tag_word) in [
            (
                "s2_31bt_fist_m32int_negative_zero_fnstsw.case.json",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bt_fist_m32int_negative_zero_fnstsw.case.json").as_slice(),
                0x0000_0000_0030_4520,
                0x4520,
                0xfffd,
            ),
            (
                "s2_31bt_fistp_m32int_positive_zero_fnstsw.case.json",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bt_fistp_m32int_positive_zero_fnstsw.case.json").as_slice(),
                0x0000_0000_0030_4d20,
                0x4d20,
                0xffff,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let before = fixture.fixture.initial_state.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(2) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} must have an observable state");
            };
            let after = value.state.x87.as_ref().unwrap();
            let initial = before.x87.as_ref().unwrap();
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(after.registers, initial.registers, "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x100000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x300001), "{name}");
            let regions = memory.snapshot();
            let left = regions.iter().find(|region| region.region_id == "data_left").unwrap();
            let right = regions.iter().find(|region| region.region_id == "data_right").unwrap();
            assert_eq!(left.bytes_hex, "00", "{name}");
            assert_eq!(right.bytes_hex, "000000eeff11223344556677889900", "{name}");
        }
    }

    #[test]
    fn fstp_m64fp_literal_fixtures_store_then_pop_and_compose_with_fnstsw() {
        for (bytes, expected_rax, retired) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31l_fstp_m64fp.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31l_fstp_m64fp_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_4d00,
                2,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31l fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31l fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(
                after.registers,
                fixture
                    .fixture
                    .initial_state
                    .x87
                    .as_ref()
                    .unwrap()
                    .registers
            );
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], "000000000000f83f");
        }
    }

    #[test]
    fn fstp_m80fp_literal_fixtures_store_raw_binary80_and_compose_with_fnstsw() {
        for (bytes, expected_rax, retired) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31q_fstp_m80fp.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31q_fstp_m80fp_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_4d00,
                2,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31q fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31q fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(
                after.registers,
                fixture
                    .fixture
                    .initial_state
                    .x87
                    .as_ref()
                    .unwrap()
                    .registers
            );
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..28], "00000000000000c0ff3f");
        }

        let template: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31q_fstp_m80fp.case.json"
        ))
        .unwrap();
        for bytes in ["db39", "48db38", "9bdb38", "db38dfe1"] {
            let mut nearby = template.clone();
            let code = &mut nearby["memory"][0];
            code["initial_bytes_hex"] = serde_json::Value::String(bytes.into());
            code["length"] = serde_json::Value::from(bytes.len() / 2);
            code["comparison_mask_hex"] = serde_json::Value::String("ff".repeat(bytes.len() / 2));
            nearby["stop_rip"] = serde_json::Value::String(format!(
                "0x{:016x}",
                0x0010_0000 + (bytes.len() / 2) as u64
            ));
            assert!(
                v2::Fixture::from_json(&serde_json::to_vec(&nearby).unwrap()).is_err(),
                "the S2-31q schema must reject {bytes}"
            );
        }
    }

    #[test]
    fn fstp_m80fp_literal_zero_fixtures_preserve_sign_and_run_fnstsw() {
        for (bytes, expected_rax, retired, raw) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31an_fstp_m80fp_zero.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                1,
                "00000000000000000000",
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31an_fstp_m80fp_negative_zero_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d00,
                2,
                "00000000000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31an fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31an fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory.snapshot().into_iter()
                .find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[16..36], raw);
        }
    }

    #[test]
    fn fstp_m80fp_literal_infinity_fixtures_preserve_raw_sign_and_run_fnstsw() {
        for (bytes, expected_rax, retired, raw) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ao_fstp_m80fp_infinity.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                1,
                "0000000000000080ff7f",
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ao_fstp_m80fp_negative_infinity_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d00,
                2,
                "0000000000000080ffff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31ao fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31ao fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory.snapshot().into_iter()
                .find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[16..36], raw);
        }
    }

    #[test]
    fn fstp_m80fp_literal_qnan_fixtures_preserve_payload_and_run_fnstsw() {
        for (bytes, expected_rax, retired, raw) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ar_fstp_m80fp_qnan.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                1,
                "01000000000000c0ff7f",
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ar_fstp_m80fp_negative_indefinite_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d00,
                2,
                "00000000000000c0ffff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31ar fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31ar fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory.snapshot().into_iter()
                .find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[16..36], raw);
        }
    }

    #[test]
    fn fstp_m80fp_literal_snan_fixtures_preserve_signaling_bits_and_run_fnstsw() {
        for (bytes, expected_rax, retired, raw) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31as_fstp_m80fp_snan.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                1,
                "0100000000000080ff7f",
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31as_fstp_m80fp_negative_snan_payload_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d00,
                2,
                "efcdab8967452381ffff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31as fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31as fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory.snapshot().into_iter()
                .find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[16..36], raw);
        }
    }

    #[test]
    fn fstp_m80fp_literal_subnormal_fixtures_preserve_raw_bytes_and_run_fnstsw() {
        for (bytes, expected_rax, retired, raw) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31at_fstp_m80fp_subnormal.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                1,
                "01000000000000000000",
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31at_fstp_m80fp_negative_subnormal_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d00,
                2,
                "ffffffffffffff7f0080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31at fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31at fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4d00));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory.snapshot().into_iter()
                .find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[16..36], raw);
        }
    }

    #[test]
    fn fstp_m80fp_literal_sticky_status_fixtures_preserve_ie_de_oe_ue_pe() {
        for (bytes, expected_rax, expected_status, retired) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ba_fstp_m80fp_sticky_status.case.json")
                    .as_slice(),
                0x0000_0000_0030_0008,
                0x4d23,
                1,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ba_fstp_m80fp_negative_snan_sticky_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d23,
                0x4d23,
                2,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bi_fstp_m80fp_negative_snan_sticky_ue_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_4d10,
                0x4d10,
                2,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bs_fstp_m80fp_negative_snan_sticky_oe_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_0808,
                0x0808,
                2,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31ba fixture schema");
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(retired) }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31ba fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(expected_status));
            assert_eq!(after.tag_word, HexU64(0xffff));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0008));
            assert_eq!(
                after.registers,
                fixture.fixture.initial_state.x87.as_ref().unwrap().registers
            );
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(
                &stack.bytes_hex[16..36],
                &fixture.fixture.initial_state.x87.as_ref().unwrap().registers[0]
            );
        }
    }

    #[test]
    fn fld_m32fp_literal_fixtures_expand_binary32_values_and_reject_bad_class() {
        for (bytes, expected_rax, expected_raw, expected_tag_word, retired, expected_status) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31s_fld_m32fp.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                "00000000000000000000",
                0x7ffc,
                1,
                0x7d00,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31s_fld_m32fp_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                "00000000000000000080",
                0x7ffc,
                2,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31af_fld_m32fp_infinity.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                "0000000000000080ff7f",
                0xbffc,
                1,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31af_fld_m32fp_negative_infinity_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_7d00,
                "0000000000000080ffff",
                0xbffc,
                2,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ah_fld_m32fp_qnan.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                "00000000000000c0ff7f",
                0xbffc,
                1,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ah_fld_m32fp_negative_qnan_payload_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_7d00,
                "00000000004523c1ffff",
                0xbffc,
                2,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aj_fld_m32fp_snan.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                "00000000000100c0ff7f",
                0xbffc,
                1,
                0x7d01,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aj_fld_m32fp_negative_snan_payload_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_7d01,
                "00000000004523e1ffff",
                0xbffc,
                2,
                0x7d01,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31ah fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31s fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(expected_status));
            assert_eq!(after.tag_word, HexU64(expected_tag_word));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(after.registers[7], expected_raw);
            for physical in 0..7 {
                assert_eq!(
                    after.registers[physical],
                    fixture
                        .fixture
                        .initial_state
                        .x87
                        .as_ref()
                        .unwrap()
                        .registers[physical]
                );
            }
            let regions = memory.snapshot();
            assert_eq!(
                regions
                    .iter()
                    .find(|region| region.region_id == "stack")
                    .unwrap()
                    .bytes_hex,
                fixture.fixture.memory[1].initial_bytes_hex
            );
            assert_eq!(
                regions
                    .iter()
                    .find(|region| region.region_id == "canary")
                    .unwrap()
                    .bytes_hex,
                "a5"
            );
        }

        let invalid = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ak_fld_m32fp_invalid_status.case.json"
        ))
        .expect("S2-31ak binary32 invalid-status fixture schema");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&invalid.fixture).unwrap();
        let result = execute_fixture_v2(&invalid, &mut memory);
        result.validate_for(&invalid).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("invalid-status rejection must preserve an observable state");
        };
        assert_eq!(value.state, invalid.fixture.initial_state);
        let stack = memory
            .snapshot()
            .into_iter()
            .find(|region| region.region_id == "stack")
            .unwrap();
        assert_eq!(stack.bytes_hex, invalid.fixture.memory[1].initial_bytes_hex);
        let canary = memory
            .snapshot()
            .into_iter()
            .find(|region| region.region_id == "canary")
            .unwrap();
        assert_eq!(canary.bytes_hex, "a5");

        let invalid_json: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ak_fld_m32fp_invalid_status.case.json"
        ))
        .unwrap();
        for source in ["0000803f", "0100807f", "0000c07f", "ffffbf7f"] {
            let mut source_class_irrelevant = invalid_json.clone();
            source_class_irrelevant["memory"][1]["initial_bytes_hex"] =
                serde_json::Value::String(source.into());
            v2::Fixture::from_json(&serde_json::to_vec(&source_class_irrelevant).unwrap())
                .unwrap_or_else(|error| panic!("environment gate should admit {source}: {error}"));
        }
        let mut ue_only_unsupported = invalid_json.clone();
        ue_only_unsupported["initial_state"]["x87"]["status_word"] =
            serde_json::Value::String("0x0000000000000010".into());
        assert!(
            v2::Fixture::from_json(&serde_json::to_vec(&ue_only_unsupported).unwrap()).is_err(),
            "the D900 schema must not admit a UE-only environment-rejected fixture"
        );
        let mut clean_snan = invalid_json;
        clean_snan["initial_state"]["x87"]["status_word"] =
            serde_json::Value::String("0x0000000000004500".into());
        clean_snan["memory"][1]["initial_bytes_hex"] = serde_json::Value::String("0100807f".into());
        assert!(v2::Fixture::from_json(&serde_json::to_vec(&clean_snan).unwrap()).is_err());
    }

    #[test]
    fn fld_m64fp_literal_fixtures_expand_binary64_and_reject_bad_class() {
        for (bytes, retired, raw, expected_tag_word, expected_status) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31t_fld_m64fp.case.json")
                    .as_slice(),
                1,
                "00000000000000000000",
                0x7ffc,
                0x7d00,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31t_fld_m64fp_fnstsw.case.json"
                )
                .as_slice(),
                2,
                "00000000000000000000",
                0x7ffc,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ae_fld_m64fp_infinity.case.json")
                    .as_slice(),
                1,
                "0000000000000080ff7f",
                0xbffc,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ae_fld_m64fp_negative_infinity_fnstsw.case.json")
                    .as_slice(),
                2,
                "0000000000000080ffff",
                0xbffc,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ag_fld_m64fp_qnan.case.json")
                    .as_slice(),
                1,
                "00000000000000c0ff7f",
                0xbffc,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ag_fld_m64fp_negative_qnan_payload_fnstsw.case.json")
                    .as_slice(),
                2,
                "00e0d5c4b3a291c0ffff",
                0xbffc,
                0x7d00,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ai_fld_m64fp_snan.case.json")
                    .as_slice(),
                1,
                "00080000000000c0ff7f",
                0xbffc,
                0x7d01,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ai_fld_m64fp_negative_snan_payload_fnstsw.case.json")
                    .as_slice(),
                2,
                "00f8ffffffffffffffff",
                0xbffc,
                0x7d01,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31ae fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31u fixture must produce observable state")
            };
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(
                value.state.gpr[0],
                HexU64(if retired == 1 {
                    0x0030_0004
                } else {
                    0x0030_0000 | expected_status
                })
            );
            assert_eq!(after.status_word, HexU64(expected_status));
            assert_eq!(after.tag_word, HexU64(expected_tag_word));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(after.registers[7], raw);
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(stack.bytes_hex, fixture.fixture.memory[1].initial_bytes_hex);
            let canary = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "canary")
                .unwrap();
            assert_eq!(canary.bytes_hex, "a5");
        }
        let invalid = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ak_fld_m64fp_invalid_status.case.json"
        ))
        .expect("invalid-status fixture schema");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&invalid.fixture).unwrap();
        let result = execute_fixture_v2(&invalid, &mut memory);
        result.validate_for(&invalid).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("invalid-status rejection must preserve an observable state")
        };
        assert_eq!(value.state, invalid.fixture.initial_state);
        let stack = memory
            .snapshot()
            .into_iter()
            .find(|region| region.region_id == "stack")
            .unwrap();
        assert_eq!(stack.bytes_hex, invalid.fixture.memory[1].initial_bytes_hex);
        let mut clean_environment = invalid.fixture.clone();
        clean_environment
            .initial_state
            .x87
            .as_mut()
            .unwrap()
            .status_word = HexU64(0x4500);
        assert!(v2::Fixture::from_json(&serde_json::to_vec(&clean_environment).unwrap()).is_err());
        let mut ue_only_unsupported: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ak_fld_m64fp_invalid_status.case.json"
        ))
        .unwrap();
        ue_only_unsupported["initial_state"]["x87"]["status_word"] =
            serde_json::Value::String("0x0000000000000010".into());
        assert!(
            v2::Fixture::from_json(&serde_json::to_vec(&ue_only_unsupported).unwrap()).is_err(),
            "the DD00 schema must not admit a UE-only environment-rejected fixture"
        );
        let template: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31t_fld_m64fp.case.json"
        ))
        .unwrap();
        for bytes in ["dd01", "dd08", "48dd00", "9bdd00", "67dd00", "dd00dfe1"] {
            let mut nearby = template.clone();
            nearby["memory"][0]["initial_bytes_hex"] = serde_json::Value::String(bytes.into());
            nearby["memory"][0]["length"] = serde_json::Value::from(bytes.len() / 2);
            nearby["memory"][0]["comparison_mask_hex"] =
                serde_json::Value::String("ff".repeat(bytes.len() / 2));
            nearby["stop_rip"] = serde_json::Value::String(format!(
                "0x{:016x}",
                0x0010_0000 + (bytes.len() / 2) as u64
            ));
            assert!(
                v2::Fixture::from_json(&serde_json::to_vec(&nearby).unwrap()).is_err(),
                "S2-31t schema must reject {bytes}"
            );
        }
        let mut rejected_subnormal: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ak_fld_m64fp_invalid_status.case.json"
        ))
        .unwrap();
        rejected_subnormal["initial_state"]["x87"]["status_word"] =
            serde_json::Value::String("0x0000000000004500".into());
        rejected_subnormal["memory"][1]["initial_bytes_hex"] =
            serde_json::Value::String("0100000000000000".into());
        assert!(v2::Fixture::from_json(&serde_json::to_vec(&rejected_subnormal).unwrap()).is_err());
    }

    #[test]
    fn fld_m80fp_historical_flags_are_schema_valid_and_preserved() {
        for (bytes, expected_sticky_flags) in [
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31ec_fld_m80fp_all_flags.case.json"
                )
                .as_slice(),
                0x003f,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31ed_fld_m80fp_sf_ie.case.json"
                )
                .as_slice(),
                0x007f,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .expect("historical x87 flags admitted for exact DB28");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            let Observation::Available { value } = result.snapshot else {
                panic!("FLD m80fp fixture must produce an observable state");
            };
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(
                x87.status_word.get() & expected_sticky_flags,
                expected_sticky_flags
            );
            assert_eq!(x87.registers[7], "0100000000000080ff7f");
        }
    }

    #[test]
    fn fld_m80fp_literal_fixtures_load_raw_binary80_and_reject_bad_class() {
        for (bytes, expected_rax, retired, expected_raw, expected_tag_word) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31r_fld_m80fp.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "00000000000000000000",
                0x7ffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31r_fld_m80fp_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "00000000000000000080",
                0x7ffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31x_fld_m80fp_subnormal.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "01000000000000000000",
                0xbffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31x_fld_m80fp_largest_negative_subnormal_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "ffffffffffffff7f0080",
                0xbffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31aa_fld_m80fp_infinity.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "0000000000000080ff7f",
                0xbffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31aa_fld_m80fp_negative_infinity_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "0000000000000080ffff",
                0xbffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31ab_fld_m80fp_qnan.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "35120000000000c0ff7f",
                0xbffc,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31ab_fld_m80fp_indefinite_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "00000000000000c0ffff",
                0xbffc,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ac_fld_m80fp_snan.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "0100000000000080ff7f",
                0xbffc,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ac_fld_m80fp_snan_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "ffffffffffffffbfffff",
                0xbffc,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ad_fld_m80fp_pseudo_denormal.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
                "00000000000000800000",
                0xbffc,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ad_fld_m80fp_negative_max_pseudo_denormal_fnstsw.case.json")
                    .as_slice(),
                0x0000_0000_0030_7d00,
                2,
                "ffffffffffffffff0080",
                0xbffc,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("FLD m80fp fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
            panic!("FLD m80fp fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x7d00));
            assert_eq!(after.tag_word, HexU64(expected_tag_word));
            assert_eq!(
                (after.tag_word.get() >> 14) & 3,
                if expected_tag_word == 0xbffc { 0b10 } else { 0b01 }
            );
            assert_eq!(after.status_word.get() & 0x0012, 0, "no new DE/UE");
            assert_eq!(after.status_word.get() & 0x0001, 0, "no IE");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(after.registers[7], expected_raw);
            for physical in 0..7 {
                assert_eq!(
                    after.registers[physical],
                    fixture
                        .fixture
                        .initial_state
                        .x87
                        .as_ref()
                        .unwrap()
                        .registers[physical]
                );
            }
            let regions = memory.snapshot();
            assert_eq!(
                regions
                    .iter()
                    .find(|region| region.region_id == "stack")
                    .unwrap()
                    .bytes_hex,
                expected_raw
            );
            assert_eq!(
                regions
                    .iter()
                    .find(|region| region.region_id == "canary")
                    .unwrap()
                    .bytes_hex,
                "a5"
            );
        }

        let invalid = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31r_fld_m80fp_invalid_class.case.json"
        ))
        .expect("invalid-status fixture schema");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&invalid.fixture).unwrap();
        let result = execute_fixture_v2(&invalid, &mut memory);
        result.validate_for(&invalid).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::Unsupported { .. }));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(0) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("invalid-status rejection must preserve an observable state");
        };
        assert_eq!(value.state, invalid.fixture.initial_state);
        let stack = memory
            .snapshot()
            .into_iter()
            .find(|region| region.region_id == "stack")
            .unwrap();
        assert_eq!(stack.bytes_hex, invalid.fixture.memory[1].initial_bytes_hex);
        let canary = memory
            .snapshot()
            .into_iter()
            .find(|region| region.region_id == "canary")
            .unwrap();
        assert_eq!(canary.bytes_hex, "a5");

        let template: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31r_fld_m80fp_invalid_class.case.json"
        ))
        .unwrap();
        for (raw, should_be_admitted) in [
            ("01000000000000000000", false),
            ("01000000000000000080", false),
            ("00000000000000000000", false),
            ("00000000000000000080", false),
            ("00000000000000800000", false),
            ("00000000000000800080", false),
            ("ffffffffffffff7f0000", false),
            ("0000000000000080003f", false),
            ("0000000000000080ff7f", false),
            ("0000000000000080ffff", false),
            ("00000000000000c0ff7f", false),
            ("00000000000000c0ffff", false),
            ("0100000000000080ffff", false),
            ("0100000000000080ff7f", false),
            ("0100000000000040ff7f", false),
            ("0100000000000040ffff", false),
            ("5555555555555595ff7f", false),
            ("5555555555555595ffff", false),
            ("ffffffffffffffbfff7f", false),
            ("ffffffffffffffbfffff", false),
            ("0100000000000000ff7f", false),
            ("0100000000000000ffff", false),
            ("0000000000000000ff7f", true),
            ("0000000000000000ffff", false),
        ] {
            let mut nearby = template.clone();
            nearby["memory"][1]["initial_bytes_hex"] = serde_json::Value::String(raw.into());
            let parsed = v2::Fixture::from_json(&serde_json::to_vec(&nearby).unwrap());
            assert_eq!(
                parsed.is_ok(),
                should_be_admitted,
                "S2-31ac schema admission for raw binary80 {raw}"
            );
        }
    }

    #[test]
    fn fst_m32fp_signed_zero_fixtures_preserve_or_pop_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_zero) in [
            (
                "positive FST zero",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31al_fst_m32fp_positive_zero.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffd,
                "00000000000000000000",
            ),
            (
                "negative FST zero with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31al_fst_m32fp_negative_zero_fnstsw.case.json").as_slice(),
                0x0030_4500,
                0x4500,
                0xfffd,
                "00000000000000000080",
            ),
            (
                "positive FSTP zero",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31al_fstp_m32fp_positive_zero.case.json").as_slice(),
                0x0030_0004,
                0x4d00,
                0xffff,
                "00000000000000000000",
            ),
            (
                "negative FSTP zero with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31al_fstp_m32fp_negative_zero_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "00000000000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(fixture.fixture.instruction_budget) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_zero, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory.snapshot().into_iter().find(|region| region.region_id == "stack").unwrap();
            let expected_memory = if raw_zero.ends_with("80") {
                "00000080"
            } else {
                "00000000"
            };
            assert_eq!(&stack.bytes_hex[8..16], expected_memory, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_signed_infinity_fixtures_store_exact_bytes_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_infinity, stored) in [
            (
                "positive FST m32 infinity",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aq_fst_m32fp_positive_infinity.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffe,
                "0000000000000080ff7f",
                "0000807f",
            ),
            (
                "negative FSTP m32 infinity with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aq_fstp_m32fp_negative_infinity_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "0000000000000080ffff",
                "000080ff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_infinity, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], stored, "{name}");
        }
    }

    #[test]
    fn fld_fst_m32fp_maximum_finite_fixtures_preserve_exponent_127() {
        for (
            name,
            bytes,
            expected_rax,
            expected_status,
            expected_tag_word,
            expected_register_index,
            expected_register,
            expected_fip,
            expected_memory_offset,
            expected_output,
        ) in [
            (
                "FLD positive maximum finite",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bb_fld_m32fp_positive_max_finite.case.json").as_slice(),
                0x0030_0004,
                0x7d00,
                0x3ffc,
                7,
                "0000000000ffffff7e40",
                0x0010_0000,
                0,
                "ffff7f7f",
            ),
            (
                "FST positive maximum finite",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bb_fst_m32fp_positive_max_finite.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffc,
                0,
                "0000000000ffffff7e40",
                0x0010_0000,
                8,
                "ffff7f7f",
            ),
            (
                "FSTP negative maximum finite with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bb_fstp_m32fp_negative_max_finite_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                0,
                "0000000000ffffff7ec0",
                0x0010_0000,
                8,
                "ffff7fff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[expected_register_index], expected_register, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(expected_fip), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(
                &stack.bytes_hex[expected_memory_offset..expected_memory_offset + 8],
                expected_output,
                "{name}"
            );
        }
    }

    #[test]
    fn fld_fst_m64fp_maximum_finite_fixtures_preserve_exponent_1023() {
        for (
            name,
            bytes,
            expected_rax,
            expected_status,
            expected_tag_word,
            register_index,
            expected_register,
            expected_memory,
        ) in [
            (
                "FLD positive maximum finite",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bc_fld_m64fp_positive_max_finite.case.json").as_slice(),
                0x0030_0004,
                0x7d00,
                0x3ffc,
                7,
                "00f8fffffffffffffe43",
                None,
            ),
            (
                "FST positive maximum finite",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bc_fst_m64fp_positive_max_finite.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffc,
                0,
                "00f8fffffffffffffe43",
                Some("ffffffffffffef7f"),
            ),
            (
                "FSTP negative maximum finite with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bc_fstp_m64fp_negative_max_finite_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                0,
                "00f8fffffffffffffec3",
                Some("ffffffffffffefff"),
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[register_index], expected_register, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            if let Some(expected_memory) = expected_memory {
                let stack = memory
                    .snapshot()
                    .into_iter()
                    .find(|region| region.region_id == "stack")
                    .unwrap();
                assert_eq!(&stack.bytes_hex[8..24], expected_memory, "{name}");
            }
        }
    }

    #[test]
    fn fst_m32fp_exact_subnormal_fixtures_preserve_de_and_observe_fnstsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive minimum subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bd_fst_m32fp_positive_min_subnormal.case.json").as_slice(),
                0x0030_0004,
                0x4502,
                0xfffc,
                "00000000000000806a3f",
                "01000000",
            ),
            (
                "FSTP negative minimum subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bd_fstp_m32fp_negative_min_subnormal_fnstsw.case.json").as_slice(),
                0x0030_4d02,
                0x4d02,
                0xffff,
                "00000000000000806abf",
                "01000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}: {:?}", result.outcome);
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_exact_subnormal_fixtures_preserve_de_and_observe_fnstsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive minimum binary64 subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31be_fst_m64fp_positive_min_subnormal.case.json").as_slice(),
                0x0030_0004,
                0x4502,
                0xfffc,
                "0000000000000080cd3b",
                "0100000000000000",
            ),
            (
                "FSTP negative minimum binary64 subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31be_fstp_m64fp_negative_min_subnormal_fnstsw.case.json").as_slice(),
                0x0030_4d02,
                0x4d02,
                0xffff,
                "0000000000000080cdbb",
                "0100000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}: {:?}", result.outcome);
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory.snapshot().into_iter().find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[8..24], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_inexact_subnormal_fixtures_observe_ue_pe_and_fnstsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive 1.5 minimum binary64 subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bg_fst_m64fp_positive_1_5_minsub.case.json").as_slice(),
                0x0030_0004,
                0x4732,
                0xfffc,
                "00000000000000c0cd3b",
                "0200000000000000",
            ),
            (
                "FST positive 0.75 minimum binary64 subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bk_fst_m64fp_positive_0_75_minsub_fnstsw.case.json").as_slice(),
                0x0030_4732,
                0x4732,
                0xfffc,
                "00000000000000c0cc3b",
                "0100000000000000",
            ),
            (
                "FSTP negative 1.5 minimum binary64 subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bg_fstp_m64fp_negative_1_5_minsub_fnstsw.case.json").as_slice(),
                0x0030_4f32,
                0x4f32,
                0xffff,
                "00000000000000c0cdbb",
                "0200000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}: {:?}", result.outcome);
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory.snapshot().into_iter().find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[8..24], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_binary80_subnormal_fixtures_observe_underflow_and_preserve_raw_source() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive binary80 subnormal to minimum binary64 subnormal",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bm_fst_m64fp_positive_min_subnormal_fnstsw.case.json").as_slice(),
                0x0030_4730,
                0x4730,
                0xfffe,
                "01000000000000000000",
                "0100000000000000",
            ),
            (
                "FSTP negative binary80 subnormal to signed zero",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bm_fstp_m64fp_negative_signed_zero_fnstsw.case.json").as_slice(),
                0x0030_4d30,
                0x4d30,
                0xffff,
                "01000000000000000080",
                "0000000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}: FCW={:04x} FSW={:04x}", value.state.x87.as_ref().unwrap().control_word.0, value.state.x87.as_ref().unwrap().status_word.0);
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory.snapshot().into_iter().find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[8..24], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_inexact_subnormal_fixtures_observe_ue_pe_with_fnstsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive 1.5 minimum subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bf_fst_m32fp_positive_1_5_minsub_fnstsw.case.json").as_slice(),
                0x0030_4732,
                0x4732,
                0xfffc,
                "00000000000000c06a3f",
                "02000000",
            ),
            (
                "FST positive 0.75 minimum subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bj_fst_m32fp_positive_0_75_minsub_fnstsw.case.json").as_slice(),
                0x0030_4732,
                0x4732,
                0xfffc,
                "00000000000000c0693f",
                "01000000",
            ),
            (
                "FST negative binary80 subnormal to minimum binary32 subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bl_fst_m32fp_negative_min_subnormal_fnstsw.case.json").as_slice(),
                0x0030_4730,
                0x4730,
                0xfffe,
                "01000000000000000080",
                "01000080",
            ),
            (
                "FST with pre-existing UE and FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bh_fst_m32fp_sticky_ue_fnstsw.case.json").as_slice(),
                0x0030_0230,
                0x0230,
                0xfffc,
                "00000000000000c06a3f",
                "02000000",
            ),
            (
                "FSTP negative 1.5 minimum subnormal with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bf_fstp_m32fp_negative_1_5_minsub_fnstsw.case.json").as_slice(),
                0x0030_4f32,
                0x4f32,
                0xffff,
                "00000000000000c06abf",
                "02000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}: {:?}", result.outcome);
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory.snapshot().into_iter().find(|region| region.region_id == "stack").unwrap();
            assert_eq!(&stack.bytes_hex[8..16], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_binary80_exponent_minus_127_fixtures_observe_minimum_normal_flags() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive binary80 exponent -127 at nearest minimum-normal threshold",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bn_fst_m32fp_positive_minimum_normal_nearest_tie_fnstsw.case.json").as_slice(),
                0x0030_4730,
                0x4730,
                0xfffc,
                "0000000000ffffff803f",
                "00008000",
            ),
            (
                "FSTP negative binary80 exponent -127 toward negative with no new UE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bn_fstp_m32fp_negative_minimum_normal_directed_fnstsw.case.json").as_slice(),
                0x0030_4f20,
                0x4f20,
                0xffff,
                "0000000080ffffff80bf",
                "00008080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}: {:?}",
                result.outcome
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_binary80_exponent_minus_1023_fixtures_observe_minimum_normal_flags() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw) in [
            (
                "FST positive binary80 exponent -1023 at nearest minimum-normal threshold",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bo_fst_m64fp_positive_minimum_normal_nearest_tie_fnstsw.case.json").as_slice(),
                0x0030_4730,
                0x4730,
                0xfffc,
                "00f8ffffffffffff003c",
            ),
            (
                "FSTP negative binary80 exponent -1023 toward negative with no new UE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bo_fstp_m64fp_negative_minimum_normal_directed_fnstsw.case.json").as_slice(),
                0x0030_4f20,
                0x4f20,
                0xffff,
                "ffffffffffffffff00bc",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}: {:?}",
                result.outcome
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], if expected_tag == 0xffff { "0000000000001080" } else { "0000000000001000" }, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_binary80_exponent_127_overflow_fixtures_observe_oe_pe_c1() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive exponent-127 binary80 midpoint rounds to infinity",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bp_fst_m32fp_positive_infinity_overflow_nearest_fnstsw.case.json").as_slice(),
                0x0030_4728,
                0x4728,
                0xfffc,
                "0000000080ffffff7e40",
                "0000807f",
            ),
            (
                "FSTP negative exponent-127 binary80 toward-negative overflow",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bp_fstp_m32fp_negative_infinity_overflow_directed_fnstsw.case.json").as_slice(),
                0x0030_4f28,
                0x4f28,
                0xffff,
                "ffffffffffffffff7ec0",
                "000080ff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}: {:?}",
                result.outcome
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_binary80_exponent_1023_overflow_fixtures_observe_oe_pe_c1() {
        for (name, bytes, expected_rax, expected_status, expected_tag, expected_raw, expected_bits) in [
            (
                "FST positive exponent-1023 binary80 midpoint rounds to infinity",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bq_fst_m64fp_positive_infinity_overflow_nearest_fnstsw.case.json").as_slice(),
                0x0030_4728,
                0x4728,
                0xfffc,
                "00fcfffffffffffffe43",
                "000000000000f07f",
            ),
            (
                "FSTP negative exponent-1023 binary80 toward-negative overflow",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31bq_fstp_m64fp_negative_infinity_overflow_directed_fnstsw.case.json").as_slice(),
                0x0030_4f28,
                0x4f28,
                0xffff,
                "00fcfffffffffffffec3",
                "000000000000f0ff",
            ),
            (
                "exact FST remains admitted with OE already sticky",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31br_m64fp_sticky_oe_exact_store_fnstsw.case.json").as_slice(),
                0x0030_4508,
                0x4508,
                0xfffc,
                "0000000000000080ff3f",
                "000000000000f03f",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}: {:?}",
                result.outcome
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag), "{name}");
            assert_eq!(x87.registers[0], expected_raw, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], expected_bits, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_quiet_nan_fixtures_preserve_payload_conversion_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_nan, stored) in [
            (
                "positive FST m32 quiet NaN",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31av_fst_m32fp_positive_qnan.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffe,
                "00000000000000c0ff7f",
                "0000c07f",
            ),
            (
                "negative FSTP m32 quiet NaN with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31av_fstp_m32fp_negative_qnan_payload_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "f0debc9a785634d2ffff",
                "5634d2ff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_nan, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], stored, "{name}");
        }
    }

    #[test]
    fn fst_m32fp_signaling_nan_fixtures_quiet_payload_set_ie_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_nan, stored) in [
            (
                "positive FST m32 signaling NaN",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ax_fst_m32fp_positive_snan.case.json").as_slice(),
                0x0030_0004,
                0x4501,
                0xfffe,
                "0100000000000080ff7f",
                "0000c07f",
            ),
            (
                "negative FSTP m32 signaling NaN with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ax_fstp_m32fp_negative_snan_payload_fnstsw.case.json").as_slice(),
                0x0030_4d01,
                0x4d01,
                0xffff,
                "f0debc9a78563492ffff",
                "5634d2ff",
            ),
            (
                "positive FST m32 signaling NaN with pre-existing IE",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ay_fst_m32fp_positive_snan_sticky_ie.case.json").as_slice(),
                0x0030_0004,
                0x4501,
                0xfffe,
                "0100000000000080ff7f",
                "0000c07f",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_nan, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..16], stored, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_signed_zero_fixtures_preserve_or_pop_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_zero) in [
            (
                "positive FST m64 zero",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31am_fst_m64fp_positive_zero.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffd,
                "00000000000000000000",
            ),
            (
                "negative FST m64 zero with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31am_fst_m64fp_negative_zero_fnstsw.case.json").as_slice(),
                0x0030_4500,
                0x4500,
                0xfffd,
                "00000000000000000080",
            ),
            (
                "positive FSTP m64 zero",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31am_fstp_m64fp_positive_zero.case.json").as_slice(),
                0x0030_0004,
                0x4d00,
                0xffff,
                "00000000000000000000",
            ),
            (
                "negative FSTP m64 zero with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31am_fstp_m64fp_negative_zero_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "00000000000000000080",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(fixture.fixture.instruction_budget) },
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_zero, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(
                &stack.bytes_hex[8..24],
                if raw_zero.ends_with("80") {
                    "0000000000000080"
                } else {
                    "0000000000000000"
                },
                "{name}"
            );
        }
    }

    #[test]
    fn fst_m64fp_signed_infinity_fixtures_store_exact_bytes_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_infinity, stored) in [
            (
                "positive FST m64 infinity",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ap_fst_m64fp_positive_infinity.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffe,
                "0000000000000080ff7f",
                "000000000000f07f",
            ),
            (
                "negative FSTP m64 infinity with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ap_fstp_m64fp_negative_infinity_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "0000000000000080ffff",
                "000000000000f0ff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_infinity, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], stored, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_quiet_nan_fixtures_preserve_payload_conversion_and_observe_fsw() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_nan, stored) in [
            (
                "positive FST m64 quiet NaN",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31au_fst_m64fp_positive_quiet_nan.case.json").as_slice(),
                0x0030_0004,
                0x4500,
                0xfffe,
                "00000000000000c0ff7f",
                "000000000000f87f",
            ),
            (
                "negative FSTP m64 quiet NaN with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31au_fstp_m64fp_negative_quiet_nan_fnstsw.case.json").as_slice(),
                0x0030_4d00,
                0x4d00,
                0xffff,
                "ffffffffffffffffffff",
                "ffffffffffffffff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_nan, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], stored, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_signaling_nan_fixtures_quiet_payload_and_observe_ie() {
        for (name, bytes, expected_rax, expected_status, expected_tag_word, raw_nan, stored) in [
            (
                "positive FST m64 signaling NaN",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aw_fst_m64fp_positive_signaling_nan.case.json").as_slice(),
                0x0030_0004,
                0x4501,
                0xfffe,
                "0100000000000080ff7f",
                "000000000000f87f",
            ),
            (
                "negative FSTP m64 signaling NaN with FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31aw_fstp_m64fp_negative_signaling_nan_fnstsw.case.json").as_slice(),
                0x0030_4d01,
                0x4d01,
                0xffff,
                "f0debc9a78563492ffff",
                "9b5713cf8a46faff",
            ),
            (
                "negative FSTP m64 signaling NaN with pre-existing IE and FNSTSW",
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ay_fstp_m64fp_negative_snan_sticky_ie_fnstsw.case.json").as_slice(),
                0x0030_4d01,
                0x4d01,
                0xffff,
                "f0debc9a78563492ffff",
                "9b5713cf8a46faff",
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("{name}: invalid fixture schema: {error}"));
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}), "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name}: expected observable CPU state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax), "{name}");
            assert_eq!(value.state.rip, fixture.fixture.stop_rip.unwrap(), "{name}");
            let x87 = value.state.x87.as_ref().unwrap();
            assert_eq!(x87.status_word, HexU64(expected_status), "{name}");
            assert_eq!(x87.tag_word, HexU64(expected_tag_word), "{name}");
            assert_eq!(x87.registers[0], raw_nan, "{name}");
            assert_eq!(x87.instruction_pointer, HexU64(0x0010_0000), "{name}");
            assert_eq!(x87.data_pointer, HexU64(0x0030_0004), "{name}");
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], stored, "{name}");
        }
    }

    #[test]
    fn fst_m64fp_literal_fixtures_store_without_pop_and_compose_with_fnstsw() {
        for (bytes, expected_rax, retired) in [
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_31m_fst_m64fp.case.json")
                    .as_slice(),
                0x0000_0000_0030_0004,
                1,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31m_fst_m64fp_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_4500,
                2,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31m fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31m fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x4500));
            assert_eq!(after.tag_word, HexU64(0xfffc));
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0004));
            assert_eq!(
                after.registers,
                fixture
                    .fixture
                    .initial_state
                    .x87
                    .as_ref()
                    .unwrap()
                    .registers
            );
            let stack = memory
                .snapshot()
                .into_iter()
                .find(|region| region.region_id == "stack")
                .unwrap();
            assert_eq!(&stack.bytes_hex[8..24], "000000000000f83f");
        }
    }

    #[test]
    fn fild_m32_literal_fixtures_push_to_st7_and_compose_with_fnstsw() {
        for (bytes, expected_rax, retired) in [
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31n_fild_m32int_success.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_0001,
                1,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31n_fild_m32int_fnstsw.case.json"
                )
                .as_slice(),
                0x0000_0000_0030_7d00,
                2,
            ),
        ] {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31n fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(retired)
                }
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31n fixture must produce an observable state");
            };
            assert_eq!(value.state.gpr[0], HexU64(expected_rax));
            let after = value.state.x87.as_ref().unwrap();
            assert_eq!(after.status_word, HexU64(0x7d00));
            assert_eq!(after.tag_word, HexU64(0x3ffc));
            assert_eq!(after.registers[7], "0000000000000080ff3f");
            assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
            assert_eq!(after.data_pointer, HexU64(0x0030_0001));
            let memory_after = memory.snapshot();
            let source_left = memory_after
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap();
            assert_eq!(source_left.bytes_hex, "01");
        }
    }

    #[test]
    fn fistp_m16int_literal_fixtures_cover_rounding_edges_and_rejections() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/x86/stage2");
        let successful = [
            ("rc0_positive", 2_i16, true, true),
            ("rc0_negative", -2, true, true),
            ("rc1_positive", 1, true, false),
            ("rc1_negative", -2, true, true),
            ("rc2_positive", 2, true, true),
            ("rc2_negative", -1, true, false),
            ("rc3_positive", 1, true, false),
            ("rc3_negative", -1, true, false),
            ("fnstsw_tie", -2, true, false),
            ("exact_max", i16::MAX, false, false),
            ("exact_min", i16::MIN, false, false),
            ("rounded_max", 32767, true, false),
            ("rounded_min", i16::MIN, true, false),
        ];
        for (suffix, expected, inexact, incremented) in successful {
            let name = format!("s2_31d_fistp_m16int_{suffix}.case.json");
            let bytes = std::fs::read(directory.join(&name)).unwrap();
            let fixture = v2::Fixture::from_json(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let before = fixture.fixture.initial_state.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let initial_memory = memory.snapshot();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(if suffix == "fnstsw_tie" { 2 } else { 1 })
                },
                "{name}"
            );
            let left = memory
                .snapshot()
                .into_iter()
                .find(|r| r.region_id == "data_left")
                .unwrap();
            let right = memory
                .snapshot()
                .into_iter()
                .find(|r| r.region_id == "data_right")
                .unwrap();
            let bytes = expected.to_le_bytes();
            assert_eq!(left.bytes_hex, format!("{:02x}", bytes[0]), "{name}");
            assert_eq!(
                right.bytes_hex,
                format!("{:02x}{}", bytes[1], "ccddeeff11223344556677889900"),
                "{name}"
            );
            assert_ne!(memory.snapshot(), initial_memory, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let before_x87 = before.x87.as_ref().unwrap();
            let after = value.state.x87.as_ref().unwrap();
            let expected_fsw = (before_x87.status_word.get() & !(7 << 11 | 1 << 9))
                | (1 << 11)
                | if inexact { 0x20 } else { 0 }
                | if incremented { 0x200 } else { 0 };
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word.get() & 3, 3, "{name}");
            assert_eq!(after.registers, before_x87.registers, "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x100000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x300001), "{name}");
            let mut expected_state = before;
            expected_state.rip = HexU64(if suffix == "fnstsw_tie" {
                0x100004
            } else {
                0x100002
            });
            let expected_x87 = expected_state.x87.as_mut().unwrap();
            expected_x87.status_word = HexU64(expected_fsw);
            expected_x87.tag_word = HexU64((expected_x87.tag_word.get() & !3) | 3);
            expected_x87.instruction_pointer = HexU64(0x100000);
            expected_x87.data_pointer = HexU64(0x300001);
            if suffix == "fnstsw_tie" {
                expected_state.gpr[0] =
                    HexU64((expected_state.gpr[0].get() & !0xffff) | u64::from(expected_fsw));
            }
            assert_eq!(value.state, expected_state, "{name}: full CPU state");
        }

        for suffix in ["invalid_tag", "invalid_status", "invalid_control"] {
            let name = format!("s2_31d_fistp_m16int_{suffix}.case.json");
            let bytes = std::fs::read(directory.join(&name)).unwrap();
            let fixture = v2::Fixture::from_json(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let initial_memory = memory.snapshot();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::Unsupported { .. }),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(0) },
                "{name}"
            );
            assert_eq!(memory.snapshot(), initial_memory, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            assert_eq!(value.state, fixture.fixture.initial_state, "{name}");
        }
    }

    #[test]
    fn fist_m16int_literal_fixtures_cover_no_pop_fnstsw_and_rejections() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/x86/stage2");
        let successful = [
            ("rc0_positive", 2_i16, true, true),
            ("fnstsw_tie", -2, true, false),
            ("exact_max", i16::MAX, false, false),
            ("exact_min", i16::MIN, false, false),
        ];
        for (suffix, expected, inexact, incremented) in successful {
            let name = format!("s2_31e_fist_m16int_{suffix}.case.json");
            let bytes = std::fs::read(directory.join(&name)).unwrap();
            let fixture = v2::Fixture::from_json(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let before = fixture.fixture.initial_state.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let initial_memory = memory.snapshot();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            let instruction_count = if suffix == "fnstsw_tie" { 2 } else { 1 };
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(instruction_count)
                },
                "{name}"
            );
            let regions = memory.snapshot();
            let left = regions.iter().find(|r| r.region_id == "data_left").unwrap();
            let right = regions
                .iter()
                .find(|r| r.region_id == "data_right")
                .unwrap();
            let bytes = expected.to_le_bytes();
            assert_eq!(left.bytes_hex, format!("{:02x}", bytes[0]), "{name}");
            assert_eq!(
                right.bytes_hex,
                format!("{:02x}{}", bytes[1], "ccddeeff11223344556677889900"),
                "{name}"
            );
            assert_ne!(regions, initial_memory, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let before_x87 = before.x87.as_ref().unwrap();
            let after = value.state.x87.as_ref().unwrap();
            let expected_fsw = (before_x87.status_word.get() & !(1 << 9))
                | if inexact { 0x20 } else { 0 }
                | if incremented { 0x200 } else { 0 };
            assert_eq!(after.status_word, HexU64(expected_fsw), "{name}");
            assert_eq!(after.tag_word, before_x87.tag_word, "{name}");
            assert_eq!(after.registers, before_x87.registers, "{name}");
            assert_eq!(after.instruction_pointer, HexU64(0x100000), "{name}");
            assert_eq!(after.data_pointer, HexU64(0x300001), "{name}");
            let mut expected_state = before;
            expected_state.rip = HexU64(0x100000 + 2 * instruction_count);
            let expected_x87 = expected_state.x87.as_mut().unwrap();
            expected_x87.status_word = HexU64(expected_fsw);
            expected_x87.instruction_pointer = HexU64(0x100000);
            expected_x87.data_pointer = HexU64(0x300001);
            if suffix == "fnstsw_tie" {
                expected_state.gpr[0] =
                    HexU64((expected_state.gpr[0].get() & !0xffff) | u64::from(expected_fsw));
            }
            assert_eq!(value.state, expected_state, "{name}: complete CPU state");
        }

        for suffix in ["invalid_tag", "invalid_status", "invalid_control"] {
            let name = format!("s2_31e_fist_m16int_{suffix}.case.json");
            let bytes = std::fs::read(directory.join(&name)).unwrap();
            let fixture = v2::Fixture::from_json(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let initial_memory = memory.snapshot();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::Unsupported { .. }),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available { value: HexU64(0) },
                "{name}"
            );
            assert_eq!(memory.snapshot(), initial_memory, "{name}");
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            assert_eq!(value.state, fixture.fixture.initial_state, "{name}");
        }
    }

    #[test]
    fn fistp_m16int_signed_zero_fixture_stores_word_zero_and_observes_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31bu_fistp_m16int_negative_zero_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31bu fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31bu fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d20));
        assert_eq!(after.status_word, HexU64(0x4d20));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "00ccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_signed_zero_fixture_stores_qword_zero_and_observes_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31bv_fistp_m64int_negative_zero_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31bv fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31bv fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d20));
        assert_eq!(after.status_word, HexU64(0x4d20));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000003344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_quiet_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ce_fistp_m64int_negative_qnan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ce fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ce fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d21));
        assert_eq!(after.status_word, HexU64(0x4d21));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000803344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_signaling_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ch_fistp_m64int_negative_snan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ch fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ch fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d21));
        assert_eq!(after.status_word, HexU64(0x4d21));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000803344556677889900"
        );
    }

    #[test]
    fn fist_m32int_signaling_nan_fixture_observes_ie_with_fnstsw() {
        let bytes =
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_31ci_fist_snan_fnstsw.case.json");
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ci FIST fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ci FIST fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4501));
        assert_eq!(after.status_word, HexU64(0x4501));
        assert_eq!(after.tag_word, HexU64(0xfffe));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_exact_fixture_preserves_incoming_ie_without_pe() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ci_fistp_exact_ie_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ci exact-store fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ci exact-store fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d01));
        assert_eq!(after.status_word, HexU64(0x4d01));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "01"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_positive_overflow_fixture_stores_indefinite_and_observes_ie() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cj_fistp_m32int_positive_overflow_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cj overflow fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cj overflow fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d01));
        assert_eq!(after.status_word, HexU64(0x4d01));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fist_m32int_positive_roundback_fixture_preserves_in_range_result_and_observes_pe() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cj_fist_m32int_positive_roundback_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cj roundback fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cj roundback fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4520));
        assert_eq!(after.status_word, HexU64(0x4520));
        assert_eq!(after.tag_word, HexU64(0xfffc));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "ff"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "ffff7feeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_infinity_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cb_fistp_m64int_negative_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cb fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cb fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4d21));
        assert_eq!(after.status_word, HexU64(0x4d21));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000803344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_negative_fraction_fixture_rounds_and_observes_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31by_fistp_m64int_negative_fraction_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31by fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31by fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4f20));
        assert_eq!(after.status_word, HexU64(0x4f20));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "ff"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "ffffffffffffff3344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_subnormal_fixture_loads_stores_observes_and_clears_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cs_fld_fistp_m64int_negative_subnormal_fnstsw_fnclex.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cs fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cs code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(5) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cs fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0220));
        assert_eq!(after.status_word, HexU64(0x0200));
        assert_eq!(after.tag_word, initial_x87.tag_word);
        assert_eq!((after.status_word.get() >> 11) & 7, 0);
        assert_eq!(after.registers[7], "ffffffffffffff7f0080");
        assert_ne!(after.registers[7], initial_x87.registers[7]);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_000c));
        assert_eq!(after.data_pointer, HexU64(0x0000_4001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "qword_output")
                .unwrap()
                .bytes_hex,
            "a5ffffffffffffffffa5a5a5a5a5a5a5"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "m80_input")
                .unwrap()
                .bytes_hex,
            "ffffffffffffff7f0080"
        );
    }

    #[test]
    fn fistp_m32int_negative_fraction_fixture_rounds_and_observes_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31bw_fistp_m32int_negative_fraction_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31bw fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31bw fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4f20));
        assert_eq!(after.status_word, HexU64(0x4f20));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "ff"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "ffffffeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_infinity_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31bz_fistp_m32int_negative_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31bz fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31bz fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_pseudo_infinity_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ct_fistp_m32int_negative_pseudo_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ct fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31ct code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ct fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m16int_pseudo_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cx_fistp_m16int_negative_pseudo_nan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cx fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cx code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cx fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "aa"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "0080ddeeff11223344556677889900aa"
        );
    }

    #[test]
    fn fistp_m32int_pseudo_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cw_fistp_m32int_negative_pseudo_nan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cw fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cw code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cw fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_unnormal_fixture_stores_indefinite_and_sets_ie() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cz_fistp_m32int_negative_unnormal.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cz fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cz code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let initial = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cz fixture snapshot unavailable");
        };
        let initial_x87 = initial.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_0001));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900aa"
        );
    }

    #[test]
    fn fistp_m16int_pseudo_infinity_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cu_fistp_m16int_negative_pseudo_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cu fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cu code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cu fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "80ccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_pseudo_infinity_fixture_observes_ie_then_clears_it() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cv_fistp_m64int_negative_pseudo_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cv fixture schema");
        let code_hex = &fixture
            .fixture
            .memory
            .iter()
            .find(|region| region.region_id == "code")
            .expect("S2-31cv code region")
            .initial_bytes_hex;
        let code = code_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "bounded x87 remains JIT-denied"
        );
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(3) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cv fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4900));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000000000000803344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_quiet_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cc_fistp_m32int_negative_qnan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cc fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cc fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m32int_signaling_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cf_fistp_m32int_negative_snan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cf fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cf fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "000080eeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m16int_quiet_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cd_fistp_m16int_negative_qnan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cd fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cd fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "80ccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m16int_signaling_nan_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31cg_fistp_m16int_negative_snan_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31cg fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31cg fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "00"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "80ccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m16int_infinity_fixture_observes_ie_with_fnstsw() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31ca_fistp_m16int_negative_infinity_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31ca fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31ca fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4901));
        assert_eq!(after.status_word, HexU64(0x4901));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "0080"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "bbccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m16int_negative_fraction_fixture_rounds_and_observes_status() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_31bx_fistp_m16int_negative_fraction_fnstsw.case.json"
        );
        let fixture = v2::Fixture::from_json(bytes).expect("S2-31bx fixture schema");
        let before = fixture.fixture.initial_state.clone();
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(2) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("S2-31bx fixture snapshot unavailable");
        };
        let initial_x87 = before.x87.as_ref().unwrap();
        let after = value.state.x87.as_ref().unwrap();
        assert_eq!(value.state.gpr[0], HexU64(0x0030_4f20));
        assert_eq!(after.status_word, HexU64(0x4f20));
        assert_eq!(after.tag_word, HexU64(0xffff));
        assert_eq!(after.registers, initial_x87.registers);
        assert_eq!(after.instruction_pointer, HexU64(0x0010_0000));
        assert_eq!(after.data_pointer, HexU64(0x0030_0001));
        let regions = memory.snapshot();
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_left")
                .unwrap()
                .bytes_hex,
            "ff"
        );
        assert_eq!(
            regions
                .iter()
                .find(|region| region.region_id == "data_right")
                .unwrap()
                .bytes_hex,
            "ffccddeeff11223344556677889900"
        );
    }

    #[test]
    fn fistp_m64int_literal_fixtures_cover_qword_boundaries_and_overflow() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/x86/stage2");
        for (suffix, expected, count, rax_after, status_word) in [
            (
                "exact_max",
                0x7fff_ffff_ffff_ffff_u64,
                1_u64,
                0x0000_0000_0030_0001_u64,
                0x4d00_u64,
            ),
            (
                "negative_min_fnstsw",
                0x8000_0000_0000_0000_u64,
                2_u64,
                0x0000_0000_0030_4d00_u64,
                0x4d00_u64,
            ),
            (
                "positive_overflow",
                0x8000_0000_0000_0000_u64,
                2_u64,
                0x0000_0000_0030_4d01_u64,
                0x4d01_u64,
            ),
        ] {
            let name = format!("s2_31f_fistp_m64int_{suffix}.case.json");
            let bytes = std::fs::read(directory.join(&name)).unwrap();
            let fixture = v2::Fixture::from_json(&bytes)
                .unwrap_or_else(|error| panic!("{name} failed schema validation: {error}"));
            let before = fixture.fixture.initial_state.clone();
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(
                matches!(result.outcome, v2::Outcome::StopAddress {}),
                "{name}"
            );
            assert_eq!(
                result.instructions_executed,
                Observation::Available {
                    value: HexU64(count)
                },
                "{name}"
            );
            let regions = memory.snapshot();
            let left = regions.iter().find(|r| r.region_id == "data_left").unwrap();
            let right = regions
                .iter()
                .find(|r| r.region_id == "data_right")
                .unwrap();
            let bytes = expected.to_le_bytes();
            assert_eq!(left.bytes_hex, format!("{:02x}", bytes[0]), "{name}");
            assert_eq!(
                right.bytes_hex,
                format!(
                    "{}3344556677889900",
                    bytes[1..]
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>()
                ),
                "{name}"
            );
            let Observation::Available { value } = result.snapshot else {
                panic!("{name} snapshot unavailable");
            };
            let mut expected_state = before;
            expected_state.rip = HexU64(0x100000 + 2 * count);
            expected_state.gpr[0] = HexU64(rax_after);
            let expected_x87 = expected_state.x87.as_mut().unwrap();
            expected_x87.status_word = HexU64(status_word);
            expected_x87.tag_word = HexU64(0xffff);
            expected_x87.instruction_pointer = HexU64(0x100000);
            expected_x87.data_pointer = HexU64(0x300001);
            assert_eq!(value.state, expected_state, "{name}: full CPU state");
        }
    }

    #[test]
    fn fld_oe_project_fixtures_load_and_observe_sticky_status() {
        let fixtures: [(&[u8], u16, bool); 6] = [
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fld_m32fp_seeded_oe_fnstsw.case.json"
                ),
                0x0008,
                false,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fld_m64fp_seeded_oe_fnstsw.case.json"
                ),
                0x0008,
                false,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fst_fld_m32fp_overflow_infinity_nearest_fnstsw_fnclex.case.json"
                ),
                0x0028,
                true,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fst_fld_m32fp_overflow_infinity_upward_fnstsw_fnclex.case.json"
                ),
                0x0028,
                true,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fst_fld_m64fp_overflow_infinity_nearest_fnstsw_fnclex.case.json"
                ),
                0x0028,
                true,
            ),
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_31du_fst_fld_m64fp_overflow_infinity_upward_fnstsw_fnclex.case.json"
                ),
                0x0028,
                true,
            ),
        ];
        for (bytes, observed_flags, cleared) in fixtures {
            let fixture = v2::Fixture::from_json(bytes).expect("S2-31du fixture schema");
            let mut memory =
                od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
            let result = execute_fixture_v2(&fixture, &mut memory);
            result.validate_for(&fixture).unwrap();
            assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
            let Observation::Available { value } = result.snapshot else {
                panic!("S2-31du fixture snapshot unavailable");
            };
            let x87 = value.state.x87.as_ref().unwrap();
            if cleared {
                assert_eq!(x87.status_word.get() & 0x3f, 0);
                assert_eq!(
                    value.state.gpr[0].get() as u16 & observed_flags,
                    observed_flags
                );
                assert_eq!(value.state.gpr[0].get() as u16 & 0x0200, 0);
                let stack = value
                    .memory
                    .iter()
                    .find(|region| region.region_id == "stack")
                    .unwrap();
                assert!(
                    stack.bytes_hex.contains(
                        if fixture.fixture.memory[0]
                            .initial_bytes_hex
                            .starts_with("d9")
                        {
                            "0000807f"
                        } else {
                            "000000000000f07f"
                        }
                    )
                );
            } else {
                assert_eq!(x87.status_word.get() as u16 & 0x3f, observed_flags);
                assert_eq!(
                    value.state.gpr[0].get() as u16 & observed_flags,
                    observed_flags
                );
            }
        }
    }

    #[test]
    fn paddw_literal_fixture_runs_in_interpreter_and_jit_stays_denied() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_35_6_paddw_register.case.json"
        ))
        .expect("PADDW schema");
        fixture.fixture.validate().unwrap();
        let code = fixture
            .fixture
            .memory
            .iter()
            .find(|r| r.region_id == "code")
            .unwrap()
            .initial_bytes_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(od_jit::compile(&code).is_err(), "PADDW remains JIT-denied");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("PADDW fixture snapshot unavailable")
        };
        assert_eq!(&value.state.sse.as_ref().unwrap().xmm[8][..4], "1013");
    }

    #[test]
    fn punpckhdq_literal_fixture_runs_in_interpreter_and_jit_stays_denied() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_35_29_punpckhdq_register.case.json"
        ))
        .expect("PUNPCKHDQ schema");
        fixture.fixture.validate().unwrap();
        let code = fixture
            .fixture
            .memory
            .iter()
            .find(|r| r.region_id == "code")
            .unwrap()
            .initial_bytes_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        assert!(
            od_jit::compile(&code).is_err(),
            "PUNPCKHDQ remains JIT-denied"
        );
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("PUNPCKHDQ fixture snapshot unavailable")
        };
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[8],
            "08090a0b88898a8b0c0d0e0f8c8d8e8f"
        );
    }
    #[test]
    fn packsswb_literal_fixture_runs_in_interpreter_and_jit_stays_denied() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_35_32_packsswb_register.case.json"
        ))
        .expect("PACKSSWB schema");
        fixture.fixture.validate().unwrap();
        let code = [0x66, 0x45, 0x0f, 0x63, 0xc1];
        assert!(
            od_jit::compile(&code).is_err(),
            "PACKSSWB remains JIT-denied"
        );
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("PACKSSWB snapshot unavailable")
        };
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[8],
            "80807f7f7f800000807f7f7f7f7fff80"
        );
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[9],
            "0080ff7f8000ff008001ff00ffff0080"
        );
    }

    #[test]
    fn packuswb_literal_fixture_runs_in_interpreter_and_jit_stays_denied() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_35_33_packuswb_register.case.json"
        ))
        .expect("PACKUSWB schema");
        fixture.fixture.validate().unwrap();
        let code = [0x66, 0x45, 0x0f, 0x67, 0xc1];
        assert!(
            od_jit::compile(&code).is_err(),
            "PACKUSWB remains JIT-denied"
        );
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("PACKUSWB snapshot unavailable")
        };
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[8],
            "00000000017f80ffffff008000000001"
        );
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[9],
            "0001ff7f01ff80000000ffff00ff0100"
        );
    }

    #[test]
    fn packssdw_literal_fixture_runs_in_interpreter_and_jit_stays_denied() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_35_34_packssdw_register.case.json"
        ))
        .expect("PACKSSDW schema");
        fixture.fixture.validate().unwrap();
        let code = [0x66, 0x45, 0x0f, 0x6b, 0xc1];
        assert!(
            od_jit::compile(&code).is_err(),
            "PACKSSDW remains JIT-denied"
        );
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&fixture.fixture).unwrap();
        let result = execute_fixture_v2(&fixture, &mut memory);
        result.validate_for(&fixture).unwrap();
        assert!(matches!(result.outcome, v2::Outcome::StopAddress {}));
        assert_eq!(
            result.instructions_executed,
            Observation::Available { value: HexU64(1) }
        );
        let Observation::Available { value } = result.snapshot else {
            panic!("PACKSSDW snapshot unavailable")
        };
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[8],
            "ff7f0080ff7f0080fe7f0180ff7f0080"
        );
        assert_eq!(
            value.state.sse.as_ref().unwrap().xmm[9],
            "fe7f00000180ffff00800000ff7fffff"
        );
    }

    #[test]
    fn addss_memory_profile_execution_matches_independent_oracle_for_rc_and_stickies() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_37di_addss_m32_halfway.case.json"
        ))
        .expect("ADDSS m32 schema")
        .fixture;
        let pairs: [(u32, u32); 12] = [
            (0x3f80_0000, 0x3380_0000), // halfway at 1.0
            (0x3f80_0001, 0x3380_0000), // adjacent halfway
            (0x3f80_0000, 1),           // exponent gap plus denormal RHS
            (0x0000_0001, 0x8000_0000), // exact tiny cancellation
            (0x0080_0001, 0x8080_0000), // subnormal result
            (0x7f7f_ffff, 0x7300_0000), // overflow edge
            (0x7f80_0001, 0x7fc0_1234), // signaling NaN priority
            (0x7f80_0000, 0xff80_0000), // opposite infinities
            (0x7fc0_1234, 0x3f80_0000), // quiet NaN payload
            (0x0000_0000, 0x8000_0000), // opposite signed zeros
            (0x8000_0000, 0x8000_0000), // negative zeros
            (0x3f80_0000, 0x3f80_0000), // exact normal sum
        ];
        for (pair_index, (lhs, rhs)) in pairs.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    let mut fixture = template.clone();
                    fixture.case_id =
                        format!("s2_37di_oracle_pair{pair_index:02}_rc{rc}_sticky{old_sticky:02x}");
                    let sse = fixture.initial_state.sse.as_mut().unwrap();
                    let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                    xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
                    sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                    sse.mxcsr = HexU64(0x1f80 | (u64::from(rc) << 13) | u64::from(old_sticky));
                    let data = fixture
                        .memory
                        .iter_mut()
                        .find(|region| region.region_id == "data")
                        .unwrap();
                    data.initial_bytes_hex = od_testkit::memory::encode_bytes(&rhs.to_le_bytes());

                    let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                        .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                    let mut memory =
                        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    assert!(
                        matches!(&result.outcome, v2::Outcome::StopAddress {}),
                        "ADDSS profile did not execute for pair {lhs:08x}+{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {:?}",
                        result.outcome
                    );
                    assert!(matches!(&result.snapshot, Observation::Available { .. }));
                    assert_eq!(
                        result.instructions_executed,
                        Observation::Available { value: HexU64(1) }
                    );
                    result.validate_for(&loaded).unwrap_or_else(|error| {
                        panic!(
                            "ADDSS oracle mismatch for pair {lhs:08x}+{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {error:?}"
                        )
                    });
                }
            }
        }
    }

    #[test]
    fn addss_memory_unmasked_profile_matches_independent_event_masks_and_sticky_history() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ac_addss_unmasked_success.case.json"
        ))
        .expect("unmasked ADDSS schema")
        .fixture;
        let cases: [(u32, u32, bool, bool, bool); 12] = [
            (0x3f80_0000, 0x3380_0000, false, false, true), // halfway PE
            (0x7f7f_ffff, 0x7300_0000, false, false, true), // directed overflow OE+PE
            (0x3f80_0000, 1, false, true, true),            // DE then PE
            (0x3f80_0000, 0xbf80_0000, false, false, false), // exact cancellation
            (1, 1, false, true, false),                     // exact tiny subnormal result
            (0x7f80_0000, 0xff80_0000, true, false, false), // opposite infinities IE
            (0x7f80_0001, 0x3f80_0000, true, false, false), // positive SNaN
            (0xff80_0001, 0x3f80_0000, true, false, false), // negative SNaN
            (0x7fc0_1234, 0x3f80_0000, false, false, false), // positive QNaN
            (0xffc0_1234, 0x3f80_0000, false, false, false), // negative QNaN
            (0x7fc0_1234, 0x0000_0001, false, false, false), // QNaN lhs suppresses subnormal RHS DE
            (0x7f80_0000, 1, false, true, false),           // infinity plus subnormal
        ];
        for (case_index, (lhs, rhs, ie, de, pe)) in cases.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for mask_pattern in 0..8u32 {
                        for osxmmexcpt in [false, true] {
                            let im = mask_pattern & 1 != 0;
                            let dm = mask_pattern & 2 != 0;
                            let pm = mask_pattern & 4 != 0;
                            let mxcsr = (u32::from(im) << 7)
                                | (u32::from(dm) << 8)
                                | (1 << 9)
                                | (1 << 10)
                                | (1 << 11)
                                | (u32::from(pm) << 12)
                                | (rc << 13)
                                | old_sticky;
                            let pre_unmasked = (ie && !im) || (de && !dm);
                            let post_unmasked = !pre_unmasked && pe && !pm;
                            let expected_exit = if pre_unmasked || post_unmasked {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let mut fixture = template.clone();
                            fixture.case_id = format!(
                                "s2_38ac_matrix_case{case_index}_rc{rc}_sticky{old_sticky:02x}_mask{mask_pattern}_os{}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.expected_exit = expected_exit;
                            let sse = fixture.initial_state.sse.as_mut().unwrap();
                            let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                            xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
                            sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                            sse.mxcsr = HexU64(u64::from(mxcsr));
                            let data = fixture
                                .memory
                                .iter_mut()
                                .find(|region| region.region_id == "data")
                                .unwrap();
                            data.initial_bytes_hex =
                                od_testkit::memory::encode_bytes(&rhs.to_le_bytes());
                            fixture
                                .addss_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;

                            let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                                .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            let arithmetic_fault = pre_unmasked || post_unmasked;
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                arithmetic_fault,
                                "ADDSS {lhs:08x}+{rhs:08x}, RC={rc}, sticky={old_sticky:02x}, masks={mask_pattern}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                                result.outcome
                            );
                            let vector = if osxmmexcpt { 19 } else { 6 };
                            if arithmetic_fault {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing ADDSS snapshot")
                                };
                                let Observation::Available {
                                    value: Some(exception),
                                } = &snapshot.exception
                                else {
                                    panic!("missing ADDSS arithmetic exception")
                                };
                                assert_eq!(exception.vector, vector);
                            }
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!arithmetic_fault))
                                }
                            );
                            result.validate_for(&loaded).unwrap_or_else(|error| {
                                panic!(
                                    "ADDSS oracle mismatch for {lhs:08x}+{rhs:08x}, RC={rc}, sticky={old_sticky:02x}, masks={mask_pattern}, OSXMMEXCPT={osxmmexcpt}: {error:?}"
                                )
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn subss_memory_unmasked_profile_matches_raw_u32_event_mask_sticky_matrix() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ae_subss_success.case.json"
        ))
        .expect("unmasked SUBSS schema")
        .fixture;
        let cases: [(u32, u32, bool, bool, bool); 21] = [
            (0x3f80_0000, 0x3300_0000, false, false, true), // finite inexact rounding
            (0x3f80_0000, 0x3380_0000, false, false, false), // exact predecessor below one
            (0xff7f_ffff, 0x7f7f_ffff, false, false, true), // negative overflow OE+PE
            (1, 0, false, true, false),                     // exact subnormal input: DE only
            (0x3f80_0000, 1, false, true, true),            // DE then PE
            (2, 1, false, true, false),                     // exact tiny result
            (0x7f80_0000, 0x7f80_0000, true, false, false), // same-sign infinities IE
            (0x7f80_0000, 0xff80_0000, false, false, false), // opposite infinities valid
            (0x7f80_0001, 0x3f80_0000, true, false, false), // positive SNaN lhs
            (0xff80_0001, 0x3f80_0000, true, false, false), // negative SNaN lhs
            (0x3f80_0000, 0x7f80_0001, true, false, false), // positive SNaN rhs
            (0x3f80_0000, 0xff80_0001, true, false, false), // negative SNaN rhs
            (0x7fc0_1234, 0xff80_0001, true, false, false), // first QNaN selected; SNaN IE
            (0xffc0_1234, 0x3f80_0000, false, false, false), // negative QNaN
            (0x3f80_0000, 0x7fc0_1234, false, false, false), // positive QNaN memory RHS
            (0x3f80_0000, 0xffc0_1234, false, false, false), // negative QNaN memory RHS
            (0x7fc0_1234, 1, false, false, false),          // NaN suppresses subnormal DE
            (1, 0xffc0_1234, false, false, false), // QNaN memory RHS suppresses subnormal DE
            (0, 0x8000_0000, false, false, false), // signed zero result
            (0x8000_0000, 0, false, false, false), // negative zero minus positive zero
            (0x0080_0001, 0x0080_0000, false, false, false), // exact minimum subnormal
        ];
        for (case_index, (lhs, rhs, ie, de, pe)) in cases.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for mask_pattern in 0..8u32 {
                        for osxmmexcpt in [false, true] {
                            let im = mask_pattern & 1 != 0;
                            let dm = mask_pattern & 2 != 0;
                            let pm = mask_pattern & 4 != 0;
                            let mxcsr = (u32::from(im) << 7)
                                | (u32::from(dm) << 8)
                                | (1 << 9)
                                | (1 << 10)
                                | (1 << 11)
                                | (u32::from(pm) << 12)
                                | (rc << 13)
                                | old_sticky;
                            let pre_unmasked = (ie && !im) || (de && !dm);
                            let post_unmasked = !pre_unmasked && pe && !pm;
                            let arithmetic_fault = pre_unmasked || post_unmasked;
                            let mut fixture = template.clone();
                            fixture.case_id = format!(
                                "s2_38ae_matrix_case{case_index}_rc{rc}_sticky{old_sticky:02x}_mask{mask_pattern}_os{}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.expected_exit = if arithmetic_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let sse = fixture.initial_state.sse.as_mut().unwrap();
                            let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                            xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
                            sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                            sse.mxcsr = HexU64(u64::from(mxcsr));
                            fixture.memory[1].initial_bytes_hex =
                                od_testkit::memory::encode_bytes(&rhs.to_le_bytes());
                            fixture
                                .subss_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;

                            let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                                .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                arithmetic_fault,
                                "SUBSS {lhs:08x}-{rhs:08x}, RC={rc}, sticky={old_sticky:02x}, masks={mask_pattern}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                                result.outcome
                            );
                            let vector = if osxmmexcpt { 19 } else { 6 };
                            if arithmetic_fault {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing SUBSS snapshot")
                                };
                                let Observation::Available {
                                    value: Some(exception),
                                } = &snapshot.exception
                                else {
                                    panic!("missing SUBSS arithmetic exception")
                                };
                                assert_eq!(exception.vector, vector);
                            }
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!arithmetic_fault))
                                }
                            );
                            result.validate_for(&loaded).unwrap_or_else(|error| {
                                panic!("SUBSS independent memory-RHS oracle mismatch for {lhs:08x}-{rhs:08x}, RC={rc}, sticky={old_sticky:02x}, masks={mask_pattern}, OSXMMEXCPT={osxmmexcpt}: {error:?}")
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn subss_memory_unmasked_literal_fixtures_and_interpreter_only_contract() {
        use v2::ExpectedExit;

        let success_template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ae_subss_success.case.json"
        ))
        .unwrap()
        .fixture;
        let mut writable_source = success_template.clone();
        writable_source.memory[1].permissions.write = true;
        assert!(writable_source.validate().is_err());
        let mut wrong_form = success_template.clone();
        wrong_form.memory[0].initial_bytes_hex = "f30f5cc0".into();
        assert!(wrong_form.validate().is_err());
        let mut unsupported_mxcsr = success_template.clone();
        unsupported_mxcsr.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(0x1fc0);
        assert!(unsupported_mxcsr.validate().is_err());

        let fixtures: [(&[u8], ExpectedExit); 5] = [
            (
                include_bytes!(
                    "../../../tests/fixtures/x86/stage2/s2_38ae_subss_success.case.json"
                ),
                ExpectedExit::StopAddress,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ae_subss_ie_xm.case.json"),
                ExpectedExit::Exception,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ae_subss_ie_ud.case.json"),
                ExpectedExit::Exception,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ae_subss_de_xm.case.json"),
                ExpectedExit::Exception,
            ),
            (
                include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ae_subss_pe_ud.case.json"),
                ExpectedExit::Exception,
            ),
        ];
        assert!(od_jit::compile(&[0xf3, 0x0f, 0x5c, 0x00]).is_err());
        for (json, expected_exit) in fixtures {
            let loaded = v2::Fixture::from_json(json).expect("S2-38ae fixture schema");
            assert_eq!(loaded.fixture.expected_exit, expected_exit);
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result
                .validate_for(&loaded)
                .unwrap_or_else(|error| panic!("{}: {error:?}", loaded.fixture.case_id));
            assert_eq!(result.backend, od_testkit::result::Backend::Interpreter);
            for backend in [
                od_testkit::result::Backend::Jit,
                od_testkit::result::Backend::NativeX86,
            ] {
                let mut forged = result.clone();
                forged.backend = backend;
                assert!(forged.validate_for(&loaded).is_err());
            }
            match expected_exit {
                ExpectedExit::StopAddress => {
                    assert!(matches!(result.outcome, v2::Outcome::StopAddress {}))
                }
                ExpectedExit::Exception => {
                    assert!(matches!(result.outcome, v2::Outcome::Exception {}))
                }
                _ => unreachable!("only success and arithmetic exception fixtures are included"),
            }
            if expected_exit == ExpectedExit::Exception {
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(0) }
                );
            } else {
                assert_eq!(
                    result.instructions_executed,
                    Observation::Available { value: HexU64(1) }
                );
            }
            let mut tampered = result.clone();
            let Observation::Available { value } = &mut tampered.snapshot else {
                panic!("completed SUBSS fixture must include a snapshot")
            };
            let controls = value.subss_memory_rax_unmasked_controls.as_mut().unwrap();
            controls.cr4_osxmmexcpt = !controls.cr4_osxmmexcpt;
            assert!(tampered.validate_for(&loaded).is_err());
        }
    }

    #[test]
    fn subss_memory_profile_execution_matches_independent_oracle_for_rc_and_stickies() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_37dk_subss_m32_halfway.case.json"
        ))
        .expect("SUBSS m32 schema")
        .fixture;
        let pairs: [(u32, u32); 12] = [
            (0x3f80_0000, 0x3300_0000), // half-ulp below 1.0
            (0x3f80_0001, 0x3300_0000), // adjacent midpoint
            (0x3f80_0000, 1),           // exponent gap plus denormal RHS
            (0x0000_0001, 0x8000_0000), // exact tiny cancellation
            (0x0080_0001, 0x0080_0000), // subnormal difference
            (0x7f7f_ffff, 0xff00_0000), // overflow edge
            (0x7f80_0001, 0x7fc0_1234), // SNaN lhs selected and quieted
            (0x7fc0_1234, 0xff80_0001), // QNaN lhs beats SNaN rhs
            (0x7f80_0000, 0x7f80_0000), // same infinities are invalid
            (0x7f80_0000, 0xff80_0000), // opposite infinities subtract normally
            (0x0000_0000, 0x8000_0000), // opposite signed zeros
            (0x8000_0000, 0x8000_0000), // negative zero minus negative zero
        ];
        for (pair_index, (lhs, rhs)) in pairs.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    let mut fixture = template.clone();
                    fixture.case_id =
                        format!("s2_37dk_oracle_pair{pair_index:02}_rc{rc}_sticky{old_sticky:02x}");
                    let sse = fixture.initial_state.sse.as_mut().unwrap();
                    let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                    xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
                    sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                    sse.mxcsr = HexU64(0x1f80 | (u64::from(rc) << 13) | u64::from(old_sticky));
                    fixture.memory[1].initial_bytes_hex =
                        od_testkit::memory::encode_bytes(&rhs.to_le_bytes());

                    let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                        .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                    let mut memory =
                        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    assert!(
                        matches!(&result.outcome, v2::Outcome::StopAddress {}),
                        "SUBSS profile did not execute for pair {lhs:08x}-{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {:?}",
                        result.outcome
                    );
                    assert!(matches!(&result.snapshot, Observation::Available { .. }));
                    assert_eq!(
                        result.instructions_executed,
                        Observation::Available { value: HexU64(1) }
                    );
                    result.validate_for(&loaded).unwrap_or_else(|error| {
                        panic!(
                            "SUBSS oracle mismatch for pair {lhs:08x}-{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {error:?}"
                        )
                    });
                }
            }
        }
    }

    #[test]
    fn divss_memory_profile_execution_covers_priority_and_rounding_for_rc_and_stickies() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_37do_divss_m32_memory_rax.case.json"
        ))
        .expect("DIVSS m32 schema")
        .fixture;
        let pairs: [(u32, u32); 20] = [
            (0x3f80_0000, 0x4040_0000), // 1 / 3, inexact
            (0xbf80_0000, 0x4040_0000), // signed inexact
            (0x7fc0_1234, 0x3f80_0000), // quiet NaN lhs
            (0x3f80_0000, 0xffc0_5678), // quiet NaN rhs
            (0x7f80_0001, 0x7fc0_1234), // SNaN lhs before QNaN rhs
            (0x7fc0_1234, 0xff80_0001), // QNaN lhs before SNaN rhs
            (0x0000_0000, 0x0000_0000), // invalid zero / zero
            (0x7f80_0000, 0xff80_0000), // invalid infinity / infinity
            (0x3f80_0000, 0x0000_0000), // ZE, no DE
            (0x0000_0001, 0x0000_0000), // subnormal / zero: ZE suppresses DE
            (0x7f80_0000, 0x0000_0000), // infinity / zero: no ZE
            (0x3f80_0000, 0x0000_0001), // DE from subnormal divisor
            (0x0000_0001, 0x3f80_0000), // DE from subnormal dividend
            (0x0080_0000, 0x4000_0000), // exact tiny result
            (0x0080_0000, 0x4040_0000), // WPR underflow and inexact
            (0x0080_0000, 0x4b80_0000), // half minimum subnormal
            (0x00ff_ffff, 0x4000_0000), // subnormal rounding boundary
            (0x7f7f_ffff, 0x3f00_0000), // overflow and precision
            (0x7f80_0000, 0x3f80_0000), // infinity / finite
            (0x0000_0000, 0x3f80_0000), // signed zero / finite
        ];
        for (pair_index, (lhs, rhs)) in pairs.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    let mut fixture = template.clone();
                    fixture.case_id =
                        format!("s2_37do_oracle_pair{pair_index:02}_rc{rc}_sticky{old_sticky:02x}");
                    let sse = fixture.initial_state.sse.as_mut().unwrap();
                    let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                    xmm0[..4].copy_from_slice(&lhs.to_le_bytes());
                    sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                    sse.mxcsr = HexU64(0x1f80 | (u64::from(rc) << 13) | u64::from(old_sticky));
                    let data = fixture
                        .memory
                        .iter_mut()
                        .find(|region| region.region_id == "data")
                        .unwrap();
                    data.initial_bytes_hex = od_testkit::memory::encode_bytes(&rhs.to_le_bytes());

                    let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                        .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                    let mut memory =
                        od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    assert!(
                        matches!(&result.outcome, v2::Outcome::StopAddress {}),
                        "DIVSS profile did not execute for {lhs:08x}/{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {:?}",
                        result.outcome
                    );
                    assert!(matches!(&result.snapshot, Observation::Available { .. }));
                    assert_eq!(
                        result.instructions_executed,
                        Observation::Available { value: HexU64(1) }
                    );
                    result.validate_for(&loaded).unwrap_or_else(|error| {
                        panic!(
                            "DIVSS oracle mismatch for {lhs:08x}/{rhs:08x}, RC={rc}, sticky={old_sticky:02x}: {error:?}"
                        )
                    });
                }
            }
        }
    }

    #[test]
    fn divss_unmasked_memory_profile_executes_full_rc_sticky_mask_os_matrix() {
        let mut loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ai_divss_m32_unmasked_pe.case.json"
        ))
        .expect("unmasked DIVSS schema");

        loaded.fixture.divss_controls = None;
        let event_vectors: [(u32, u32, u32, bool); 27] = [
            (0x3f80_0000, 0x4040_0000, 0, true),  // 1/3 PE
            (0xbf80_0000, 0x4040_0000, 0, true),  // signed 1/3 PE
            (0x7fc0_1234, 0x3f80_0000, 0, false), // QNaN lhs alone
            (0x3f80_0000, 0xffc0_5678, 0, false), // QNaN rhs alone
            (0x7f80_0001, 0x3f80_0000, 1, false), // SNaN lhs IE
            (0x3f80_0000, 0xff80_0001, 1, false), // negative SNaN rhs IE
            (0xff80_0001, 0x3f80_0000, 1, false), // negative SNaN lhs IE
            (0x3f80_0000, 0x7f80_0001, 1, false), // positive SNaN rhs IE
            (0x0000_0000, 0x0000_0000, 1, false), // 0/0 IE
            (0x7f80_0000, 0xff80_0000, 1, false), // inf/inf IE
            (0x3f80_0000, 0x0000_0000, 4, false), // finite/signed zero ZE
            (0x0000_0001, 0x8000_0000, 4, false), // subnormal/negative zero ZE suppresses DE
            (0x3f80_0000, 0x8000_0000, 4, false), // finite / negative zero ZE
            (0x7fc0_1234, 0x0000_0000, 0, false), // QNaN suppresses same-lane ZE
            (0x7fc0_1234, 0x0000_0001, 0, false), // QNaN suppresses same-lane DE
            (0x0000_0000, 0x0000_0001, 2, false), // zero / subnormal DE
            (0x7f80_0000, 0x0000_0001, 2, false), // infinity / subnormal DE
            (0x7f80_0000, 0x0000_0000, 0, false), // inf/zero no ZE
            (0x3f80_0000, 0x0000_0001, 2, true),  // DE then overflow/PE
            (0x0000_0001, 0x3f80_0000, 2, false), // other DE, exact
            (0x0080_0000, 0x4000_0000, 0, false), // exact tiny, WPR after rounding
            (0x0080_0000, 0x4040_0000, 0, true),  // inexact tiny, WPR underflow
            (0x0080_0000, 0x4b80_0000, 0, true),  // half minimum subnormal
            (0x00ff_ffff, 0x4000_0000, 0, true),  // min-normal WPR rounding boundary
            (0x7f7f_ffff, 0x3f00_0000, 0, true),  // overflow, PE
            (0x7f80_0000, 0x3f80_0000, 0, false), // infinity / finite
            (0x8000_0000, 0x3f80_0000, 0, false), // signed zero / finite
        ];
        let profile_controls = loaded.fixture.divss_memory_rax_unmasked_controls.unwrap();
        for (vector_index, (lhs, rhs, pre_events, pe)) in event_vectors.into_iter().enumerate() {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for mask_state in 0..16u32 {
                        for os_xmmexcpt in 0..2u32 {
                            let im = mask_state & 1;
                            let dm = (mask_state >> 1) & 1;
                            let zm = (mask_state >> 2) & 1;
                            let pm = (mask_state >> 3) & 1;
                            let mxcsr_masks = (im << 7)
                                | (dm << 8)
                                | (zm << 9)
                                | (1 << 10)
                                | (1 << 11)
                                | (pm << 12);
                            let mxcsr = mxcsr_masks | (rc << 13) | old_sticky;
                            let unmasked_pre = pre_events & !((im) | (dm << 1) | (zm << 2)) != 0;
                            let unmasked_post = !unmasked_pre && pe && pm == 0;
                            let mut scenario = loaded.clone();
                            scenario.fixture.case_id = format!(
                                "s2_38ai_matrix_{vector_index}_{rc}_{old_sticky}_{mask_state}"
                            );
                            scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            scenario.fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            let xmm = v2::decode_bytes(
                                &scenario.fixture.initial_state.sse.as_ref().unwrap().xmm[0],
                            )
                            .unwrap();
                            let mut xmm = xmm;
                            xmm[..4].copy_from_slice(&lhs.to_le_bytes());
                            scenario.fixture.initial_state.sse.as_mut().unwrap().xmm[0] =
                                od_testkit::memory::encode_bytes(&xmm);
                            scenario
                                .fixture
                                .memory
                                .iter_mut()
                                .find(|r| r.region_id == "data")
                                .unwrap()
                                .initial_bytes_hex =
                                od_testkit::memory::encode_bytes(&rhs.to_le_bytes());
                            let mut controls = profile_controls;
                            controls.cr4_osxmmexcpt = os_xmmexcpt != 0;
                            scenario.fixture.divss_memory_rax_unmasked_controls = Some(controls);
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&scenario, &mut memory);
                            let vector = if controls.cr4_osxmmexcpt { 19 } else { 6 };
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                unmasked_pre || unmasked_post,
                                "DIVSS event vector {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={mask_state:x}, OSXMMEXCPT={}: {:?}",
                                controls.cr4_osxmmexcpt,
                                result.outcome
                            );
                            if unmasked_pre || unmasked_post {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing arithmetic snapshot")
                                };
                                let Observation::Available {
                                    value: Some(exception),
                                } = &snapshot.exception
                                else {
                                    panic!("missing arithmetic exception")
                                };
                                assert_eq!(exception.vector, vector);
                            }
                            result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                            "DIVSS oracle mismatch, vector {vector_index}, {lhs:08x}/{rhs:08x}, RC={rc}, sticky={old_sticky:02x}, masks={mask_state:x}, OSXMMEXCPT={}: {error:?}", controls.cr4_osxmmexcpt));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn subsd_memory_profile_execution_covers_256_operand_pairs_and_all_rc_stickies() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_37dl_subsd_m64_halfway.case.json"
        ))
        .expect("SUBSD m64 schema")
        .fixture;
        let values: [u64; 16] = [
            0x0000_0000_0000_0000, // +0
            0x8000_0000_0000_0000, // -0
            0x3ff0_0000_0000_0000, // +1
            0xbff0_0000_0000_0000, // -1
            0x3ff0_0000_0000_0001, // adjacent normal
            0x3c90_0000_0000_0000, // half ulp at 1.0
            0x0000_0000_0000_0001, // minimum subnormal
            0x000f_ffff_ffff_ffff, // maximum subnormal
            0x0010_0000_0000_0000, // minimum normal
            0x8010_0000_0000_0000, // negative minimum normal
            0x7ff0_0000_0000_0000, // +infinity
            0xfff0_0000_0000_0000, // -infinity
            0x7ff8_0000_0000_1234, // qNaN
            0x7ff0_0000_0000_1234, // sNaN
            0x7fef_ffff_ffff_ffff, // maximum finite
            0x7c90_0000_0000_0000, // overflow scale operand
        ];
        for (lhs_index, lhs) in values.into_iter().enumerate() {
            for (rhs_index, rhs) in values.into_iter().enumerate() {
                for rc in 0..4u32 {
                    for old_sticky in 0..64u32 {
                        let mut fixture = template.clone();
                        fixture.case_id = format!(
                            "s2_37dl_oracle_l{lhs_index:02}_r{rhs_index:02}_rc{rc}_sticky{old_sticky:02x}"
                        );
                        let sse = fixture.initial_state.sse.as_mut().unwrap();
                        let mut xmm0 = v2::decode_bytes(&sse.xmm[0]).unwrap();
                        xmm0[..8].copy_from_slice(&lhs.to_le_bytes());
                        sse.xmm[0] = od_testkit::memory::encode_bytes(&xmm0);
                        sse.mxcsr = HexU64(0x1f80 | (u64::from(rc) << 13) | u64::from(old_sticky));
                        fixture.memory[1].initial_bytes_hex =
                            od_testkit::memory::encode_bytes(&rhs.to_le_bytes());

                        let loaded = v2::Fixture::from_json(&fixture.to_json().unwrap())
                            .unwrap_or_else(|error| panic!("fixture validation: {error:?}"));
                        let mut memory =
                            od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
                        let result = execute_fixture_v2(&loaded, &mut memory);
                        assert!(
                            matches!(&result.outcome, v2::Outcome::StopAddress {}),
                            "SUBSD profile did not execute for pair {lhs:016x}-{rhs:016x}, RC={rc}, sticky={old_sticky:02x}: {:?}",
                            result.outcome
                        );
                        assert!(matches!(&result.snapshot, Observation::Available { .. }));
                        assert_eq!(
                            result.instructions_executed,
                            Observation::Available { value: HexU64(1) }
                        );
                        result.validate_for(&loaded).unwrap_or_else(|error| {
                            panic!(
                                "SUBSD oracle mismatch for pair {lhs:016x}-{rhs:016x}, RC={rc}, sticky={old_sticky:02x}: {error:?}"
                            )
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod rcpps_memory_matrix_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{Fixture, Outcome};
    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_37dy_rcpps_m128_memory_rhs.case.json"
    );

    #[test]
    fn memory_rhs_values_are_invariant_for_all_rc_and_sticky_histories() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        let values: [u32; 14] = [
            0x0000_0000, // +zero
            0x8000_0000, // -zero
            0x0000_0001, // +smallest subnormal
            0x8000_0001, // -smallest subnormal
            0x3f80_0000, // +1
            0xbf80_0000, // -1
            0x4000_0000, // +2
            0xc000_0000, // -2
            0x4040_0000, // +3
            0x7f7f_ffff, // largest normal
            0x7f80_0000, // +infinity
            0xff80_0000, // -infinity
            0x7fc1_2345, // quiet NaN
            0x7f81_2345, // signaling NaN
        ];
        let mut checks = 0;
        for (index, value) in values.into_iter().enumerate() {
            let lane = value
                .to_le_bytes()
                .map(|byte| format!("{byte:02x}"))
                .concat();
            let data = format!("{lane}{lane}{lane}{lane}");
            let mut reference_xmm = None;
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    let mut fixture = base.clone();
                    fixture.case_id = format!("s2_37dy_v{index}_rc{rc}_sticky{sticky:02x}");
                    fixture.memory[1].initial_bytes_hex = data.clone();
                    fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                        HexU64(0x1f80 | (rc << 13) | sticky);
                    let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                    let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    assert_eq!(result.backend, Backend::Interpreter);
                    assert!(matches!(result.outcome, Outcome::StopAddress {}));
                    assert_eq!(
                        result.instructions_executed,
                        Observation::Available { value: HexU64(1) }
                    );
                    let snapshot = match &result.snapshot {
                        Observation::Available { value } => value,
                        other => panic!("expected RCPPS snapshot, got {other:?}"),
                    };
                    let xmm0 = &snapshot.state.sse.as_ref().unwrap().xmm[0];
                    if let Some(expected) = &reference_xmm {
                        assert_eq!(
                            xmm0, expected,
                            "input={value:08x}, RC={rc}, sticky={sticky:02x}"
                        );
                    } else {
                        reference_xmm = Some(xmm0.clone());
                    }
                    assert_eq!(snapshot.memory[1].bytes_hex, data);
                    result.validate_for(&loaded).unwrap();
                    checks += 1;
                }
            }
        }
        assert_eq!(checks, 3_584);
    }
}

#[cfg(test)]
mod memory_instruction_matrix_tests {
    use super::*;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2;
    use od_testkit::v2::{Fixture, Outcome};

    const SQRTSS_UNMASKED_MATRIX_BASE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_38y_sqrtss_masked_inexact.case.json");

    const SQRTSD_UNMASKED_MATRIX_BASE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_38z_sqrtsd_masked_success.case.json");

    const ADDSD_UNMASKED_MATRIX_BASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38ad_addsd_unmasked_success.case.json"
    );

    const SQRTPD_UNMASKED_MATRIX_BASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_37de_sqrtpd_m128_memory_source_lanes_rounding.case.json"
    );

    const ADDPD_UNMASKED_MATRIX_BASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38al_addpd_memory_unmasked_masked_success.case.json"
    );

    const MULPD_UNMASKED_MATRIX_BASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38ap_mulpd_memory_unmasked_success.case.json"
    );

    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_37dz_rsqrtps_m128_memory_rhs.case.json"
    );

    #[test]
    fn all_rc_and_sticky_histories_preserve_local_memory_rhs_results() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        let mut vectors = [[0u32; 4]; 16];
        // All 23 subnormal leading-bit positions, with both signs, occupy
        // the first 12 vectors; the remaining vectors cover zeros, infinities,
        // positive normals, and signed QNaN/SNaN payload handling.
        for signed_position in 0..46 {
            let vector = signed_position / 4;
            let lane = signed_position % 4;
            let position = signed_position / 2;
            vectors[vector][lane] = (if signed_position & 1 == 1 {
                0x8000_0000
            } else {
                0
            }) | (1 << position);
        }
        vectors[12] = [0, 0x8000_0000, 0x7f80_0000, 0xff80_0000];
        vectors[13] = [0x0080_0000, 0x0080_0001, 0x7f7f_fffe, 0x7f7f_ffff];
        vectors[14] = [0x7fc1_2345, 0xffc5_4321, 0x3f80_0000, 0x4000_0000];
        vectors[15] = [0x7f81_2345, 0xff85_4321, 0x4040_0000, 0x4080_0000];
        let mut checks = 0;
        for (index, lanes) in vectors.into_iter().enumerate() {
            let data = lanes
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let mut reference_xmm = None;
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    let mut fixture = base.clone();
                    fixture.case_id = format!("s2_37dz_vector{index}_rc{rc}_sticky{sticky:02x}");
                    fixture.memory[1].initial_bytes_hex = data.clone();
                    fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                        HexU64(0x1f80 | (rc << 13) | sticky);
                    let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                    let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    assert_eq!(result.backend, Backend::Interpreter);
                    assert!(matches!(result.outcome, Outcome::StopAddress {}));
                    assert_eq!(
                        result.instructions_executed,
                        Observation::Available { value: HexU64(1) }
                    );
                    let snapshot = match &result.snapshot {
                        Observation::Available { value } => value,
                        other => panic!("expected RSQRTPS snapshot, got {other:?}"),
                    };
                    let xmm0 = &snapshot.state.sse.as_ref().unwrap().xmm[0];
                    if let Some(expected) = &reference_xmm {
                        assert_eq!(
                            xmm0, expected,
                            "vector={index}, RC={rc}, sticky={sticky:02x}"
                        );
                    } else {
                        reference_xmm = Some(xmm0.clone());
                    }
                    assert_eq!(
                        snapshot.state.sse.as_ref().unwrap().mxcsr,
                        fixture.initial_state.sse.as_ref().unwrap().mxcsr
                    );
                    assert_eq!(snapshot.memory[1].bytes_hex, data);
                    result.validate_for(&loaded).unwrap();
                    checks += 1;
                }
            }
        }
        assert_eq!(checks, 4_096);
    }

    #[test]
    fn sqrtss_unmasked_memory_covers_the_65536_raw_control_product() {
        let base = Fixture::from_json(SQRTSS_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        let operands: [u32; 16] = [
            0x0000_0000,
            0x8000_0000,
            0x7f80_0000,
            0xff80_0000,
            0x4000_0000,
            0x4080_0000,
            0x3f80_0001,
            0x7f7f_ffff,
            0x0000_0001,
            0x007f_ffff,
            0x0080_0000,
            0x0000_0002,
            0xbf80_0000,
            0x7fc1_2345,
            0xffc5_4321,
            0x7f81_2345,
        ];
        let mut checks = 0usize;
        for (raw_index, raw) in operands.into_iter().enumerate() {
            for event_mask_pattern in 0..8u32 {
                for osxmmexcpt in [false, true] {
                    for rc in 0..4u32 {
                        for sticky in 0..64u32 {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38y_matrix_{raw_index}_{event_mask_pattern}_{osxmmexcpt}_{rc}_{sticky:02x}"
                            );
                            fixture.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect();
                            let mut mxcsr = 0x1f80 | (rc << 13) | sticky;
                            for (pattern_bit, mask_bit) in [(0, 7), (1, 8), (2, 12)] {
                                if event_mask_pattern & (1 << pattern_bit) == 0 {
                                    mxcsr &= !(1 << mask_bit);
                                }
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .sqrtss_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let (expected_value, ie, mut de, mut pe) =
                                od_testkit::v2::independent_sqrtss_for_test(raw, mxcsr);
                            if ie {
                                de = false;
                                pe = false;
                            }
                            let masks = (mxcsr >> 7) & 0x3f;
                            let arithmetic_fault = ie && masks & 1 == 0
                                || de && masks & 2 == 0
                                || pe && masks & 32 == 0;
                            fixture.expected_exit = if arithmetic_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap())
                                .unwrap_or_else(|error| panic!("{}: {error}", fixture.case_id));
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result.validate_for(&loaded).unwrap_or_else(|error| panic!("raw={raw:#010x}, mask={event_mask_pattern}, os={osxmmexcpt}, rc={rc}, sticky={sticky:#04x}: {error}"));
                            let expected_vector = if arithmetic_fault {
                                Some(if osxmmexcpt { 19 } else { 6 })
                            } else {
                                None
                            };
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                expected_vector.is_some()
                            );
                            let Observation::Available { value: snapshot } = result.snapshot else {
                                panic!("missing snapshot")
                            };
                            let flags = if ie && masks & 1 == 0 {
                                1
                            } else if de && masks & 2 == 0 {
                                2
                            } else {
                                u32::from(ie) | (u32::from(de) << 1) | (u32::from(pe) << 5)
                            };
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().mxcsr.get(),
                                u64::from(mxcsr | flags)
                            );
                            if arithmetic_fault {
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().xmm[0],
                                    base.initial_state.sse.as_ref().unwrap().xmm[0]
                                );
                                assert_eq!(snapshot.state.rip, base.initial_state.rip);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(0) }
                                );
                            } else {
                                let mut xmm =
                                    base.initial_state.sse.as_ref().unwrap().xmm[0].clone();
                                let low32 = expected_value
                                    .to_le_bytes()
                                    .iter()
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect::<String>();
                                xmm.replace_range(0..8, &low32);
                                assert_eq!(snapshot.state.sse.as_ref().unwrap().xmm[0], xmm);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(1) }
                                );
                            }
                            checks += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checks, 65_536);
    }

    #[test]
    fn sqrtsd_unmasked_memory_covers_the_65536_raw_control_product() {
        let base = Fixture::from_json(SQRTSD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        let sources: [(&str, u64, u32); 16] = [
            ("positive_zero", 0x0000_0000_0000_0000, 0),
            ("negative_zero", 0x8000_0000_0000_0000, 0),
            ("positive_infinity", 0x7ff0_0000_0000_0000, 0),
            ("negative_infinity", 0xfff0_0000_0000_0000, 1),
            ("one", 0x3ff0_0000_0000_0000, 0),
            ("two", 0x4000_0000_0000_0000, 0x20),
            ("four", 0x4010_0000_0000_0000, 0),
            ("max_finite", 0x7fef_ffff_ffff_ffff, 0x20),
            ("min_normal", 0x0010_0000_0000_0000, 0),
            ("min_subnormal_1", 0x0000_0000_0000_0001, 0x02),
            ("min_subnormal_2", 0x0000_0000_0000_0002, 0x22),
            ("max_subnormal", 0x000f_ffff_ffff_ffff, 0x22),
            ("negative_subnormal", 0x8000_0000_0000_0001, 1),
            ("qnan_positive", 0x7ff8_1234_5678_9abc, 0),
            ("snan_positive", 0x7ff0_1234_5678_9abc, 1),
            ("snan_negative", 0xfff0_1234_5678_9abc, 1),
        ];
        let mut covered = 0usize;
        for (name, raw, _new_flags) in sources {
            for mask_pattern in 0..8u32 {
                for osxmmexcpt in [false, true] {
                    for rc in 0..4u32 {
                        for old_sticky in 0..64u32 {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38z_matrix_{name}_m{mask_pattern}_os{}_rc{rc}_s{old_sticky}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let mut mxcsr = 0x1f80 | (rc << 13) | old_sticky;
                            if mask_pattern & 1 == 0 {
                                mxcsr &= !(1 << 7);
                            }
                            if mask_pattern & 2 == 0 {
                                mxcsr &= !(1 << 8);
                            }
                            if mask_pattern & 4 == 0 {
                                mxcsr &= !(1 << 12);
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .sqrtsd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let (independent_result, ie, mut de, mut pe) =
                                od_testkit::v2::independent_sqrtsd_for_test(raw, mxcsr);
                            if ie {
                                de = false;
                                pe = false;
                            }
                            let masks = (mxcsr >> 7) & 0x3f;
                            let should_fault = ie && masks & 1 == 0
                                || de && masks & 2 == 0
                                || pe && masks & 32 == 0;
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            result.validate_for(&loaded).unwrap_or_else(|error| {
                                panic!("{name} mask={mask_pattern} OSXMMEXCPT={osxmmexcpt} RC={rc} old={old_sticky:#x}: {error}")
                            });
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault,
                                "{name} mask={mask_pattern} OSXMMEXCPT={osxmmexcpt} RC={rc} old={old_sticky:#x}"
                            );
                            let snapshot = match &result.snapshot {
                                Observation::Available { value } => value,
                                other => panic!("expected SQRTSD snapshot, got {other:?}"),
                            };
                            let output_mxcsr = snapshot.state.sse.as_ref().unwrap().mxcsr.get();
                            let expected_flags = if ie && masks & 1 == 0 {
                                1
                            } else if de && masks & 2 == 0 {
                                2
                            } else {
                                ie as u32 | ((de as u32) << 1) | ((pe as u32) << 5)
                            };
                            assert_eq!(output_mxcsr, u64::from(mxcsr | expected_flags));
                            if should_fault {
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().xmm[0],
                                    base.initial_state.sse.as_ref().unwrap().xmm[0]
                                );
                                assert_eq!(snapshot.state.rip, base.initial_state.rip);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(0) }
                                );
                            } else {
                                let mut expected_xmm =
                                    base.initial_state.sse.as_ref().unwrap().xmm[0].clone();
                                expected_xmm.replace_range(
                                    0..16,
                                    &format!("{:016x}", independent_result.swap_bytes()),
                                );
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().xmm[0],
                                    expected_xmm
                                );
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(1) }
                                );
                            }
                            covered += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(covered, 65_536);
    }

    #[test]
    fn addsd_unmasked_memory_covers_rounding_sticky_masks_and_operand_classes() {
        let base = Fixture::from_json(ADDSD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        let vectors: [(&str, u64, u64); 20] = [
            ("exact", 0x3ff0_0000_0000_0000, 0x3ff0_0000_0000_0000),
            ("halfway", 0x3ff0_0000_0000_0000, 0x3ca0_0000_0000_0000),
            ("cancellation", 0x3ff0_0000_0000_0000, 0xbff0_0000_0000_0000),
            ("tiny", 1, 1),
            ("subnormal_normal", 0x0010_0000_0000_0000, 1),
            (
                "overflow_midpoint",
                0x7fef_ffff_ffff_ffff,
                0x7c90_0000_0000_0000,
            ),
            ("overflow", 0x7fef_ffff_ffff_ffff, 0x7fef_ffff_ffff_ffff),
            ("infinity", 0x7ff0_0000_0000_0000, 0x3ff0_0000_0000_0000),
            (
                "invalid_infinities",
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
            ),
            ("infinity_subnormal", 0x7ff0_0000_0000_0000, 1),
            ("qnan_left", 0xfff8_1234_5678_9abc, 0x3ff0_0000_0000_0000),
            ("snan_right", 0x3ff0_0000_0000_0000, 0xfff0_1234_5678_9abc),
            ("qnan_pos_subnormal_rhs", 0x7ff8_1234_5678_9abc, 1),
            ("qnan_neg_subnormal_rhs", 0xfff8_1234_5678_9abc, 1),
            ("snan_pos_subnormal_rhs", 0x7ff0_1234_5678_9abc, 1),
            ("snan_neg_subnormal_rhs", 0xfff0_1234_5678_9abc, 1),
            ("subnormal_lhs_qnan_pos", 1, 0x7ff8_1234_5678_9abc),
            ("subnormal_lhs_qnan_neg", 1, 0xfff8_1234_5678_9abc),
            ("subnormal_lhs_snan_pos", 1, 0x7ff0_1234_5678_9abc),
            ("subnormal_lhs_snan_neg", 1, 0xfff0_1234_5678_9abc),
        ];
        let mut covered = 0usize;
        for (name, lhs, rhs) in vectors {
            for mask_pattern in 0..8u32 {
                for osxmmexcpt in [false, true] {
                    for rc in 0..4u32 {
                        for old_sticky in 0..64u32 {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38ad_{name}_m{mask_pattern}_os{}_rc{rc}_s{old_sticky:02x}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.memory[1].initial_bytes_hex = rhs
                                .to_le_bytes()
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let xmm0 = &mut fixture.initial_state.sse.as_mut().unwrap().xmm[0];
                            xmm0.replace_range(
                                0..16,
                                &lhs.to_le_bytes()
                                    .iter()
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect::<String>(),
                            );
                            let mut mxcsr = 0x1f80 | (rc << 13) | old_sticky;
                            if mask_pattern & 1 == 0 {
                                mxcsr &= !(1 << 7);
                            }
                            if mask_pattern & 2 == 0 {
                                mxcsr &= !(1 << 8);
                            }
                            if mask_pattern & 4 == 0 {
                                mxcsr &= !(1 << 12);
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .addsd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let initial_xmm0 =
                                fixture.initial_state.sse.as_ref().unwrap().xmm[0].clone();

                            let (expected_low, invalid, denormal, overflow, underflow, precision) =
                                v2::independent_addsd_for_test(lhs, rhs, mxcsr);
                            let pre_unmasked = (invalid && mxcsr & (1 << 7) == 0)
                                || (denormal && mxcsr & (1 << 8) == 0);
                            let should_fault =
                                pre_unmasked || (precision && mxcsr & (1 << 12) == 0);
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };

                            let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result.validate_for(&loaded).unwrap_or_else(|error| {
                                panic!("{name} masks={mask_pattern} OSXMMEXCPT={osxmmexcpt} RC={rc} sticky={old_sticky:#x}: {error}")
                            });
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault,
                                "{name} masks={mask_pattern} OSXMMEXCPT={osxmmexcpt} RC={rc} sticky={old_sticky:#x}"
                            );
                            let Observation::Available { value } = &result.snapshot else {
                                panic!("expected ADDSD snapshot")
                            };
                            let flags = if pre_unmasked {
                                u32::from(invalid) | (u32::from(denormal) << 1)
                            } else {
                                u32::from(invalid)
                                    | (u32::from(denormal) << 1)
                                    | (u32::from(overflow) << 3)
                                    | (u32::from(underflow) << 4)
                                    | (u32::from(precision) << 5)
                            };
                            assert_eq!(
                                value.state.sse.as_ref().unwrap().mxcsr.get(),
                                u64::from(mxcsr | flags),
                                "{name} masks={mask_pattern} OSXMMEXCPT={osxmmexcpt} RC={rc} sticky={old_sticky:#x}"
                            );
                            if should_fault {
                                assert_eq!(value.state.sse.as_ref().unwrap().xmm[0], initial_xmm0);
                                assert_eq!(value.state.rip, base.initial_state.rip);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(0) }
                                );
                            } else {
                                let mut expected_xmm =
                                    base.initial_state.sse.as_ref().unwrap().xmm[0].clone();
                                expected_xmm.replace_range(
                                    0..16,
                                    &format!(
                                        "{}",
                                        expected_low
                                            .to_le_bytes()
                                            .iter()
                                            .map(|byte| format!("{byte:02x}"))
                                            .collect::<String>()
                                    ),
                                );
                                assert_eq!(value.state.sse.as_ref().unwrap().xmm[0], expected_xmm);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(1) }
                                );
                            }
                            covered += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(covered, 81_920);
    }

    #[test]
    fn sqrtpd_unmasked_memory_covers_the_25_lane_event_products() {
        use od_testkit::v2::{Profile, SqrtpdMemoryRaxUnmaskedControlSnapshot};

        let mut base = Fixture::from_json(SQRTPD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        base.profile = Profile::LongSqrtpdMemoryRaxUnmaskedV1;
        base.sqrtpd_memory_rax_controls = None;
        base.sqrtpd_memory_rax_unmasked_controls = Some(SqrtpdMemoryRaxUnmaskedControlSnapshot {
            sse2_available: true,
            cr0_em: false,
            cr0_ts: false,
            cr4_osfxsr: true,
            cr4_osxmmexcpt: true,
        });

        // Neutral, IE, DE-only, PE-only, and DE+PE lanes. The first operand is
        // an exact root; 0x1 is exact after scaling while 0x2 and 0x3 round.
        let categories: [(&str, u64); 5] = [
            ("neutral", 0x3ff0_0000_0000_0000),
            ("ie", 0xbff0_0000_0000_0000),
            ("de_only", 0x0000_0000_0000_0001),
            ("pe_only", 0x4000_0000_0000_0000),
            ("de_pe", 0x0000_0000_0000_0002),
        ];
        let (minsub_roots, minsub_ie, minsub_de, minsub_pe) =
            od_testkit::v2::independent_sqrtpd_for_test(
                [0x0000_0000_0000_0001, 0x0000_0000_0000_0002],
                0x1f80,
            );
        assert_eq!(minsub_roots[0], 0x1e60_0000_0000_0000);
        assert_eq!((minsub_ie, minsub_de, minsub_pe), (false, true, true));
        assert_eq!(
            od_testkit::v2::independent_sqrtpd_for_test(
                [0x0000_0000_0000_0001, 0x0000_0000_0000_0001],
                0x1f80,
            ),
            (
                [0x1e60_0000_0000_0000, 0x1e60_0000_0000_0000],
                false,
                true,
                false,
            ),
            "sqrt(2^-1074) must be exact 2^-537 with DE only"
        );
        let mut checks = 0usize;
        for (first_name, first) in categories {
            for (second_name, second) in categories {
                for mask_pattern in 0..8u32 {
                    for osxmmexcpt in [false, true] {
                        for rc in 0..4u32 {
                            for old_sticky in 0..64u32 {
                                let mut fixture = base.clone();
                                fixture.case_id = format!(
                                    "s2_38ab_events_{first_name}_{second_name}_m{mask_pattern}_os{}_rc{rc}_s{old_sticky:02x}",
                                    u8::from(osxmmexcpt),
                                );
                                let raw = [first, second];
                                fixture.memory[1].initial_bytes_hex = raw
                                    .into_iter()
                                    .flat_map(u64::to_le_bytes)
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect();
                                let mut mxcsr = 0x1f80 | (rc << 13) | old_sticky;
                                for (pattern_bit, mask_bit) in [(0, 7), (1, 8), (2, 12)] {
                                    if mask_pattern & (1 << pattern_bit) == 0 {
                                        mxcsr &= !(1 << mask_bit);
                                    }
                                }
                                fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                    HexU64(u64::from(mxcsr));
                                fixture
                                    .sqrtpd_memory_rax_unmasked_controls
                                    .as_mut()
                                    .unwrap()
                                    .cr4_osxmmexcpt = osxmmexcpt;

                                let (_, ie, de, computed_pe) =
                                    od_testkit::v2::independent_sqrtpd_for_test(raw, mxcsr);
                                let masks = (mxcsr >> 7) & 0x3f;
                                let unmasked_pre = ie && masks & 1 == 0 || de && masks & 2 == 0;
                                let computed_pe = computed_pe && !unmasked_pre;
                                let arithmetic_fault =
                                    unmasked_pre || computed_pe && masks & 32 == 0;
                                fixture.expected_exit = if arithmetic_fault {
                                    v2::ExpectedExit::Exception
                                } else {
                                    v2::ExpectedExit::StopAddress
                                };

                                let loaded =
                                    Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                                let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                                let result = execute_fixture_v2(&loaded, &mut memory);
                                assert_eq!(result.backend, Backend::Interpreter);
                                result.validate_for(&loaded).unwrap_or_else(|error| {
                            panic!("{first_name}+{second_name} mask={mask_pattern} OSXMMEXCPT={osxmmexcpt}: {error}")
                        });
                                assert_eq!(
                                    matches!(result.outcome, Outcome::Exception {}),
                                    arithmetic_fault,
                                    "{first_name}+{second_name} mask={mask_pattern} OSXMMEXCPT={osxmmexcpt}"
                                );
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing SQRTPD snapshot")
                                };
                                let expected_flags = u32::from(ie)
                                    | (u32::from(de) << 1)
                                    | (u32::from(computed_pe) << 5);
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().mxcsr.get(),
                                    u64::from(mxcsr | expected_flags)
                                );
                                if arithmetic_fault {
                                    assert_eq!(
                                        snapshot.state.sse.as_ref().unwrap().xmm[0],
                                        base.initial_state.sse.as_ref().unwrap().xmm[0],
                                        "fault must suppress the whole XMM destination"
                                    );
                                    assert_eq!(snapshot.state.rip, base.initial_state.rip);
                                    assert_eq!(
                                        result.instructions_executed,
                                        Observation::Available { value: HexU64(0) }
                                    );
                                } else {
                                    assert_eq!(
                                        result.instructions_executed,
                                        Observation::Available { value: HexU64(1) }
                                    );
                                }
                                checks += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(checks, 102_400);
    }

    #[test]
    fn sqrtpd_unmasked_signed_nan_lanes_obey_ie_masks_and_delivery() {
        use od_testkit::v2::{Profile, SqrtpdMemoryRaxUnmaskedControlSnapshot};

        let mut base = Fixture::from_json(SQRTPD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        base.profile = Profile::LongSqrtpdMemoryRaxUnmaskedV1;
        base.sqrtpd_memory_rax_controls = None;
        base.sqrtpd_memory_rax_unmasked_controls = Some(SqrtpdMemoryRaxUnmaskedControlSnapshot {
            sse2_available: true,
            cr0_em: false,
            cr0_ts: false,
            cr4_osfxsr: true,
            cr4_osxmmexcpt: true,
        });

        let neutral = 0x3ff0_0000_0000_0000;
        let qnan_pos = 0x7ff8_1234_5678_9abc;
        let qnan_neg = 0xfff8_1234_5678_9abc;
        let snan_pos = 0x7ff0_1234_5678_9abc;
        let snan_neg = 0xfff0_1234_5678_9abc;
        let vectors: [(&str, [u64; 2], bool); 10] = [
            ("qnan_pos_lane0", [qnan_pos, neutral], false),
            ("qnan_neg_lane0", [qnan_neg, neutral], false),
            ("qnan_pos_lane1", [neutral, qnan_pos], false),
            ("qnan_neg_lane1", [neutral, qnan_neg], false),
            ("qnan_both_signed", [qnan_pos, qnan_neg], false),
            ("snan_pos_lane0", [snan_pos, neutral], true),
            ("snan_neg_lane0", [snan_neg, neutral], true),
            ("snan_pos_lane1", [neutral, snan_pos], true),
            ("snan_neg_lane1", [neutral, snan_neg], true),
            ("snan_both_signed", [snan_pos, snan_neg], true),
        ];
        let mut checks = 0usize;
        for (name, raw, is_snan) in vectors {
            for im_masked in [false, true] {
                for osxmmexcpt in [false, true] {
                    let mut fixture = base.clone();
                    fixture.case_id = format!(
                        "s2_38ab_nan_{name}_im{}_os{}",
                        u8::from(im_masked),
                        u8::from(osxmmexcpt),
                    );
                    fixture.memory[1].initial_bytes_hex = raw
                        .into_iter()
                        .flat_map(u64::to_le_bytes)
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    let mut mxcsr = 0x1f80u32;
                    if !im_masked {
                        mxcsr &= !(1 << 7);
                    }
                    fixture.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(u64::from(mxcsr));
                    fixture
                        .sqrtpd_memory_rax_unmasked_controls
                        .as_mut()
                        .unwrap()
                        .cr4_osxmmexcpt = osxmmexcpt;
                    let should_fault = is_snan && !im_masked;
                    fixture.expected_exit = if should_fault {
                        v2::ExpectedExit::Exception
                    } else {
                        v2::ExpectedExit::StopAddress
                    };

                    let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                    let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    result.validate_for(&loaded).unwrap_or_else(|error| {
                        panic!("{name}, IM masked={im_masked}, OSXMMEXCPT={osxmmexcpt}: {error}")
                    });
                    assert_eq!(
                        matches!(result.outcome, Outcome::Exception {}),
                        should_fault,
                        "{name}, IM masked={im_masked}, OSXMMEXCPT={osxmmexcpt}"
                    );
                    let Observation::Available { value: snapshot } = &result.snapshot else {
                        panic!("missing SQRTPD snapshot")
                    };
                    let ie = snapshot.state.sse.as_ref().unwrap().mxcsr.get() & 1 != 0;
                    assert_eq!(ie, is_snan, "QNaN must not raise IE; SNaN must raise IE");
                    if should_fault {
                        assert_eq!(
                            snapshot.state.sse.as_ref().unwrap().xmm[0],
                            base.initial_state.sse.as_ref().unwrap().xmm[0],
                            "unmasked SNaN must suppress the whole XMM destination"
                        );
                        assert_eq!(snapshot.state.rip, base.initial_state.rip);
                        assert_eq!(
                            result.instructions_executed,
                            Observation::Available { value: HexU64(0) }
                        );
                        let Observation::Available {
                            value: Some(exception),
                        } = &snapshot.exception
                        else {
                            panic!("missing SNaN exception")
                        };
                        assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                    } else {
                        assert_eq!(
                            result.instructions_executed,
                            Observation::Available { value: HexU64(1) }
                        );
                    }
                    checks += 1;
                }
            }
        }
        assert_eq!(checks, 40);
    }

    #[test]
    fn mulsd_memory_unmasked_full_ie_de_pe_mask_history_delivery_matrix() {
        let base = Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ah_mulsd_m64_memory_unmasked_rax.case.json"
        ))
        .unwrap()
        .fixture;
        let vectors = [
            (
                "snan_lhs",
                0x7ff0_0000_0000_0001,
                0x3ff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            (
                "snan_rhs",
                0x3ff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                true,
                false,
                false,
            ),
            (
                "negative_snan_lhs",
                0xfff0_0000_0000_0001,
                0x3ff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            (
                "negative_snan_rhs",
                0x3ff0_0000_0000_0000,
                0xfff0_0000_0000_0001,
                true,
                false,
                false,
            ),
            (
                "negative_qnan_lhs",
                0xfff8_0000_0000_1234,
                0x3ff0_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "negative_qnan_rhs",
                0x3ff0_0000_0000_0000,
                0xfff8_0000_0000_1234,
                false,
                false,
                false,
            ),
            (
                "qnan_subnormal",
                0x7ff8_0000_0000_1234,
                0x0000_0000_0000_0001,
                false,
                false,
                false,
            ),
            (
                "qnan_rhs",
                0x3ff0_0000_0000_0000,
                0x7ff8_0000_0000_1234,
                false,
                false,
                false,
            ),
            (
                "denormal_lhs",
                0x0000_0000_0000_0001,
                0x3ff0_0000_0000_0000,
                false,
                true,
                false,
            ),
            (
                "denormal_inexact_tiny",
                0x0000_0000_0000_0001,
                0x3ff8_0000_0000_0000,
                false,
                true,
                true,
            ),
            (
                "exact_tiny_product",
                0x0010_0000_0000_0000,
                0x3fe0_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "inexact_tiny_product",
                0x0010_0000_0000_0001,
                0x3fe0_0000_0000_0000,
                false,
                false,
                true,
            ),
            (
                "round_to_min_normal",
                0x0010_0000_0000_0000,
                0x3fef_ffff_ffff_ffff,
                false,
                false,
                true,
            ),
            (
                "zero_infinity",
                0x0000_0000_0000_0000,
                0x7ff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            (
                "negative_zero_infinity",
                0x8000_0000_0000_0000,
                0x7ff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            (
                "signed_zero_product",
                0x8000_0000_0000_0000,
                0x4000_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "signed_infinity_product",
                0xfff0_0000_0000_0000,
                0x4000_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "exact_normal_product",
                0x4000_0000_0000_0000,
                0x4000_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "overflow_product",
                0x7fef_ffff_ffff_ffff,
                0x4000_0000_0000_0000,
                false,
                false,
                true,
            ),
            (
                "inexact_product",
                0x3ff0_0000_0000_0001,
                0x3ff0_0000_0000_0001,
                false,
                false,
                true,
            ),
        ];
        let encode = |raw: u64| {
            raw.to_le_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mask_bits = [7u8, 8, 9, 12];
        let mut checks = 0usize;
        for (name, lhs, rhs, raises_ie, raises_de, raises_pe) in vectors {
            for rc in 0..4u32 {
                for sticky in 0..64u32 {
                    for mask_history in 0..16u32 {
                        for osxmmexcpt in [false, true] {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38ah_matrix_{name}_{rc}_{sticky}_{mask_history}_{osxmmexcpt}"
                            );
                            let original =
                                fixture.initial_state.sse.as_ref().unwrap().xmm[0].clone();
                            fixture.initial_state.sse.as_mut().unwrap().xmm[0] =
                                format!("{}{}", encode(lhs), &original[16..]);
                            fixture.memory[1].initial_bytes_hex = encode(rhs);
                            let mut mxcsr = 0x1f80 | (rc << 13) | sticky;
                            for (index, bit) in mask_bits.into_iter().enumerate() {
                                if mask_history & (1 << index) == 0 {
                                    mxcsr &= !(1 << bit);
                                }
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .mulsd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let unmasked_pre = raises_ie && mxcsr & (1 << 7) == 0
                                || raises_de && mxcsr & (1 << 8) == 0;
                            let unmasked_post =
                                !unmasked_pre && raises_pe && mxcsr & (1 << 12) == 0;
                            let should_fault = unmasked_pre || unmasked_post;
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result.validate_for(&loaded).unwrap_or_else(|error| panic!("{name} rc={rc} sticky={sticky:#x} masks={mask_history:#x} OSXMMEXCPT={osxmmexcpt}: {error}"));
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault,
                                "{name} rc={rc} sticky={sticky:#x} masks={mask_history:#x} OSXMMEXCPT={osxmmexcpt}"
                            );
                            if should_fault {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing MULSD snapshot");
                                };
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().xmm[0],
                                    fixture.initial_state.sse.as_ref().unwrap().xmm[0]
                                );
                                assert_eq!(snapshot.state.rip, fixture.initial_state.rip);
                                let Observation::Available {
                                    value: Some(exception),
                                } = &snapshot.exception
                                else {
                                    panic!("missing MULSD event");
                                };
                                assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                            }
                            checks += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checks, 163_840);
    }

    #[test]
    fn divsd_memory_unmasked_full_ie_ze_de_pe_mask_history_delivery_matrix() {
        let base = Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38aj_divsd_m64_memory_unmasked_rax.case.json"
        ))
        .unwrap()
        .fixture;
        // (lhs, rhs, IE, ZE, DE, PE). PE is a possible post-event for the
        // finite/subnormal quotient; DE must suppress it while unmasked.
        let vectors = [
            (
                "snan_pos_lhs",
                0x7ff0_0000_0000_0001,
                0x3ff0_0000_0000_0000,
                true,
                false,
                false,
                false,
            ),
            (
                "snan_neg_lhs",
                0xfff0_0000_0000_0001,
                0x3ff0_0000_0000_0000,
                true,
                false,
                false,
                false,
            ),
            (
                "snan_pos_rhs",
                0x3ff0_0000_0000_0000,
                0x7ff0_0000_0000_0001,
                true,
                false,
                false,
                false,
            ),
            (
                "snan_neg_rhs",
                0x3ff0_0000_0000_0000,
                0xfff0_0000_0000_0001,
                true,
                false,
                false,
                false,
            ),
            (
                "qnan_suppresses_de",
                0x7ff8_0000_0000_1234,
                0x0000_0000_0000_0001,
                false,
                false,
                false,
                false,
            ),
            (
                "qnan_suppresses_ze",
                0x7ff8_0000_0000_1234,
                0x8000_0000_0000_0000,
                false,
                false,
                false,
                false,
            ),
            (
                "zero_zero",
                0x0000_0000_0000_0000,
                0x8000_0000_0000_0000,
                true,
                false,
                false,
                false,
            ),
            (
                "infinity_infinity",
                0xfff0_0000_0000_0000,
                0x7ff0_0000_0000_0000,
                true,
                false,
                false,
                false,
            ),
            (
                "finite_over_pos_zero",
                0x3ff0_0000_0000_0000,
                0x0000_0000_0000_0000,
                false,
                true,
                false,
                false,
            ),
            (
                "subnormal_over_neg_zero",
                0x0000_0000_0000_0001,
                0x8000_0000_0000_0000,
                false,
                true,
                false,
                false,
            ),
            (
                "infinity_over_zero",
                0x7ff0_0000_0000_0000,
                0x0000_0000_0000_0000,
                false,
                false,
                false,
                false,
            ),
            (
                "zero_over_subnormal",
                0x8000_0000_0000_0000,
                0x0000_0000_0000_0001,
                false,
                false,
                true,
                false,
            ),
            (
                "infinity_over_subnormal",
                0x7ff0_0000_0000_0000,
                0x0000_0000_0000_0001,
                false,
                false,
                true,
                false,
            ),
            (
                "one_over_subnormal_de_then_pe",
                0x3ff0_0000_0000_0000,
                0x0000_0000_0000_0001,
                false,
                false,
                true,
                true,
            ),
            (
                "exact_six_over_three",
                0x4018_0000_0000_0000,
                0x4008_0000_0000_0000,
                false,
                false,
                false,
                false,
            ),
            (
                "inexact_one_third",
                0x3ff0_0000_0000_0000,
                0x4008_0000_0000_0000,
                false,
                false,
                false,
                true,
            ),
            (
                "exact_tiny",
                0x0010_0000_0000_0000,
                0x4000_0000_0000_0000,
                false,
                false,
                false,
                false,
            ),
            (
                "inexact_tiny_half_min_subnormal",
                0x0000_0000_0000_0001,
                0x4000_0000_0000_0000,
                false,
                false,
                true,
                true,
            ),
            (
                "min_normal_rounding_boundary",
                0x0010_0000_0000_0000,
                0x3ff0_0000_0000_0001,
                false,
                false,
                false,
                true,
            ),
            (
                "overflow",
                0x7fef_ffff_ffff_ffff,
                0x3fe0_0000_0000_0000,
                false,
                false,
                false,
                true,
            ),
        ];
        let encode = |raw: u64| {
            raw.to_le_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mask_bits = [7u8, 8, 9, 12]; // IM, DM, ZM, PM
        let mut checks = 0usize;
        for (name, lhs, rhs, raises_ie, raises_ze, raises_de, raises_pe) in vectors {
            for rc in 0..4u32 {
                for sticky in 0..64u32 {
                    for mask_history in 0..16u32 {
                        for osxmmexcpt in [false, true] {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38aj_matrix_{name}_{rc}_{sticky}_{mask_history}_{osxmmexcpt}"
                            );
                            let old = fixture.initial_state.sse.as_ref().unwrap().xmm[0].clone();
                            fixture.initial_state.sse.as_mut().unwrap().xmm[0] =
                                format!("{}{}", encode(lhs), &old[16..]);
                            fixture.memory[1].initial_bytes_hex = encode(rhs);
                            let mut mxcsr = 0x1f80 | (rc << 13) | sticky;
                            for (index, bit) in mask_bits.into_iter().enumerate() {
                                if mask_history & (1 << index) == 0 {
                                    mxcsr &= !(1 << bit);
                                }
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .divsd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let unmasked_pre = raises_ie && mxcsr & (1 << 7) == 0
                                || raises_ze && mxcsr & (1 << 9) == 0
                                || raises_de && mxcsr & (1 << 8) == 0;
                            let unmasked_post =
                                !unmasked_pre && raises_pe && mxcsr & (1 << 12) == 0;
                            let should_fault = unmasked_pre || unmasked_post;
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap())
                                .unwrap_or_else(|error| panic!("{}: {error}", fixture.case_id));
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            result.validate_for(&loaded).unwrap_or_else(|error| panic!("{name} rc={rc} sticky={sticky:#x} masks={mask_history:#x} OSXMMEXCPT={osxmmexcpt}: {error}"));
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault,
                                "{name} rc={rc} sticky={sticky:#x} masks={mask_history:#x} OSXMMEXCPT={osxmmexcpt}"
                            );
                            if should_fault {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("missing DIVSD snapshot")
                                };
                                assert_eq!(
                                    snapshot.state.sse.as_ref().unwrap().xmm[0],
                                    fixture.initial_state.sse.as_ref().unwrap().xmm[0]
                                );
                                assert_eq!(snapshot.state.rip, fixture.initial_state.rip);
                                assert_eq!(
                                    result.instructions_executed,
                                    Observation::Available { value: HexU64(0) }
                                );
                                let Observation::Available {
                                    value: Some(exception),
                                } = &snapshot.exception
                                else {
                                    panic!("missing DIVSD exception")
                                };
                                assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                                assert!(matches!(
                                    exception.error_code,
                                    Observation::Unavailable { .. }
                                ));
                            }
                            checks += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checks, 163_840);
    }

    #[test]
    fn addps_memory_rax_unmasked_covers_full_four_lane_mask_delivery_matrix() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ak_addps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ak ADDPS unmasked schema");
        let controls = template.fixture.addps_memory_rax_unmasked_controls.unwrap();
        // Neutral, IE, DE-only, PE-only, DE+PE and OE+PE lane representatives.
        let reps = [
            (0x3f80_0000u32, 0x3f80_0000u32, 0u8, false),
            (0x7f80_0001, 0x3f80_0000, 1, false),
            (0x0000_0001, 0x0000_0000, 2, false),
            (0x3f80_0000, 0x3380_0000, 0, true),
            (0x3f80_0000, 0x0000_0001, 2, true),
            (0x7f7f_ffff, 0x7f7f_ffff, 0, true),
        ];
        let mut cases = 0usize;
        for product in 0..6usize.pow(4) {
            let mut digits = [0usize; 4];
            let mut n = product;
            for digit in &mut digits {
                *digit = n % 6;
                n /= 6;
            }
            let lhs = digits.map(|i| reps[i].0);
            let rhs = digits.map(|i| reps[i].1);
            let invalid = digits.iter().any(|&i| reps[i].2 & 1 != 0);
            let denormal = digits.iter().any(|&i| reps[i].2 & 2 != 0);
            let precision = digits.iter().any(|&i| reps[i].3);
            for masks in 0..16u32 {
                let im = masks & 1;
                let dm = (masks >> 1) & 1;
                let zm = (masks >> 2) & 1;
                let pm = (masks >> 3) & 1;
                let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                let unmasked_post = !unmasked_pre && precision && pm == 0;
                let mxcsr = (im << 7) | (dm << 8) | (zm << 9) | (1 << 10) | (1 << 11) | (pm << 12);
                for osxmmexcpt in [false, true] {
                    let mut scenario = template.clone();
                    scenario.fixture.case_id =
                        format!("s2_38ak_matrix_{product}_{masks}_{osxmmexcpt}");
                    scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                        v2::ExpectedExit::Exception
                    } else {
                        v2::ExpectedExit::StopAddress
                    };
                    let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                    sse.mxcsr = HexU64(u64::from(mxcsr));
                    sse.xmm[0] = od_testkit::memory::encode_bytes(
                        &lhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    scenario.fixture.addps_memory_rax_unmasked_controls =
                        Some(v2::AddpsMemoryRaxUnmaskedControlSnapshot {
                            cr4_osxmmexcpt: osxmmexcpt,
                            ..controls
                        });
                    scenario
                        .fixture
                        .memory
                        .iter_mut()
                        .find(|r| r.region_id == "data")
                        .unwrap()
                        .initial_bytes_hex = od_testkit::memory::encode_bytes(
                        &rhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    let mut memory =
                        od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture).unwrap();
                    let result = execute_fixture_v2(&scenario, &mut memory);
                    assert_eq!(
                        matches!(&result.outcome, v2::Outcome::Exception {}),
                        unmasked_pre || unmasked_post,
                        "ADDPS lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                        result.outcome
                    );
                    result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                        "ADDPS independent oracle mismatch for lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"));
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 41_472);
    }

    #[test]
    fn addps_memory_rax_unmasked_covers_rc_sticky_and_cross_lane_boundaries() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ak_addps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ak ADDPS unmasked schema");
        let controls = template.fixture.addps_memory_rax_unmasked_controls.unwrap();
        let one = 0x3f80_0000u32;
        let zero = 0u32;
        let sub = 1u32;
        let qnan = 0x7fc1_2345u32;
        let snan = 0x7f80_0001u32;
        let max = 0x7f7f_ffffu32;
        let mut vectors: Vec<([u32; 4], [u32; 4], bool, bool, bool)> = Vec::new();
        let mixed_lhs = [snan, sub, one, max];
        let mixed_rhs = [one, zero, 0x3380_0000, 0x7300_0000];
        for first in 0..4 {
            for second in 0..4 {
                if second == first {
                    continue;
                }
                for third in 0..4 {
                    if third == first || third == second {
                        continue;
                    }
                    let fourth = (0..4)
                        .find(|index| *index != first && *index != second && *index != third)
                        .unwrap();
                    let permutation = [first, second, third, fourth];
                    let mut lhs = [one; 4];
                    let mut rhs = [one; 4];
                    for lane in 0..4 {
                        lhs[lane] = mixed_lhs[permutation[lane]];
                        rhs[lane] = mixed_rhs[permutation[lane]];
                    }
                    vectors.push((lhs, rhs, true, true, true));
                }
            }
        }
        // Exact tiny result (DE only), cancellation (no events), halfway,
        // exponent gap, and overflow midpoint (OE+PE).
        vectors.push(([sub, 0, 0, 0], [0, 0, 0, 0], false, true, false));
        vectors.push(([one; 4], [0xbf80_0000; 4], false, false, false));
        vectors.push(([one; 4], [0x3380_0000, 0, 0, 0], false, false, true));
        vectors.push(([one; 4], [0x3300_0000, 0, 0, 0], false, false, true));
        vectors.push((
            [max, one, one, one],
            [0x7300_0000, 0, 0, 0],
            false,
            false,
            true,
        ));
        // Signed SNaN/QNaN selection in each lane and operand position.
        for lane in 0..4 {
            for reverse in [false, true] {
                let mut lhs = [one; 4];
                let mut rhs = [one; 4];
                let sign = if lane & 1 == 0 { 0x8000_0000 } else { 0 };
                if reverse {
                    lhs[lane] = qnan | sign;
                    rhs[lane] = snan | (sign ^ 0x8000_0000);
                } else {
                    lhs[lane] = snan | sign;
                    rhs[lane] = qnan | (sign ^ 0x8000_0000);
                }
                vectors.push((lhs, rhs, true, false, false));
            }
        }
        // QNaN alone does not raise IE, and it suppresses DE only in its own
        // lane even when the other same-lane operand is subnormal.
        for lane in 0..4 {
            let sign = if lane & 1 == 0 { 0x8000_0000 } else { 0 };
            let mut lhs = [one; 4];
            let mut rhs = [one; 4];
            lhs[lane] = qnan | sign;
            rhs[lane] = sub;
            vectors.push((lhs, rhs, false, false, false));
            let mut lhs = [one; 4];
            let mut rhs = [one; 4];
            lhs[lane] = sub;
            rhs[lane] = qnan | (sign ^ 0x8000_0000);
            vectors.push((lhs, rhs, false, false, false));
        }
        // Opposite-sign infinities raise IE while another lane independently
        // contributes DE.
        vectors.push((
            [0x7f80_0000, sub, one, one],
            [0xff80_0000, zero, one, one],
            true,
            true,
            false,
        ));
        let mut cases = 0usize;
        for (vector_index, (lhs, rhs, invalid, denormal, precision)) in
            vectors.into_iter().enumerate()
        {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for masks in 0..16u32 {
                        let im = masks & 1;
                        let dm = (masks >> 1) & 1;
                        let zm = (masks >> 2) & 1;
                        let pm = (masks >> 3) & 1;
                        let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                        let unmasked_post = !unmasked_pre && precision && pm == 0;
                        let mxcsr = (im << 7)
                            | (dm << 8)
                            | (zm << 9)
                            | (1 << 10)
                            | (1 << 11)
                            | (pm << 12)
                            | (rc << 13)
                            | old_sticky;
                        for osxmmexcpt in [false, true] {
                            let mut scenario = template.clone();
                            scenario.fixture.case_id = format!(
                                "s2_38ak_boundary_{vector_index}_{rc}_{old_sticky:02x}_{masks:x}_{osxmmexcpt}"
                            );
                            scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                            sse.mxcsr = HexU64(u64::from(mxcsr));
                            sse.xmm[0] = od_testkit::memory::encode_bytes(
                                &lhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            scenario.fixture.addps_memory_rax_unmasked_controls =
                                Some(v2::AddpsMemoryRaxUnmaskedControlSnapshot {
                                    cr4_osxmmexcpt: osxmmexcpt,
                                    ..controls
                                });
                            scenario
                                .fixture
                                .memory
                                .iter_mut()
                                .find(|r| r.region_id == "data")
                                .unwrap()
                                .initial_bytes_hex = od_testkit::memory::encode_bytes(
                                &rhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&scenario, &mut memory);
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                unmasked_pre || unmasked_post,
                                "ADDPS boundary vector {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                                result.outcome
                            );
                            result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                                "ADDPS oracle mismatch, boundary {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"));
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 46 * 4 * 64 * 16 * 2);
    }

    #[test]
    fn subps_memory_rax_unmasked_covers_full_four_lane_mask_delivery_matrix() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38am SUBPS unmasked schema");
        let controls = template.fixture.subps_memory_rax_unmasked_controls.unwrap();
        // Neutral, IE, DE-only, PE-only, DE+PE and OE+PE lane representatives.
        let reps = [
            (0x3f80_0000u32, 0x3f80_0000u32, 0u8, false),
            (0x7f80_0001, 0x3f80_0000, 1, false),
            (0x0000_0001, 0x0000_0000, 2, false),
            (0x3f80_0000, 0x3300_0000, 0, true),
            (0x3f80_0000, 0x0000_0001, 2, true),
            (0x7f7f_ffff, 0xff7f_ffff, 0, true),
        ];
        let mut cases = 0usize;
        for product in 0..6usize.pow(4) {
            let mut digits = [0usize; 4];
            let mut n = product;
            for digit in &mut digits {
                *digit = n % 6;
                n /= 6;
            }
            let lhs = digits.map(|i| reps[i].0);
            let rhs = digits.map(|i| reps[i].1);
            let invalid = digits.iter().any(|&i| reps[i].2 & 1 != 0);
            let denormal = digits.iter().any(|&i| reps[i].2 & 2 != 0);
            let precision = digits.iter().any(|&i| reps[i].3);
            for masks in 0..16u32 {
                let im = masks & 1;
                let dm = (masks >> 1) & 1;
                let zm = (masks >> 2) & 1;
                let pm = (masks >> 3) & 1;
                let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                let unmasked_post = !unmasked_pre && precision && pm == 0;
                let mxcsr = (im << 7) | (dm << 8) | (zm << 9) | (1 << 10) | (1 << 11) | (pm << 12);
                for osxmmexcpt in [false, true] {
                    let mut scenario = template.clone();
                    scenario.fixture.case_id =
                        format!("s2_38am_matrix_{product}_{masks}_{osxmmexcpt}");
                    scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                        v2::ExpectedExit::Exception
                    } else {
                        v2::ExpectedExit::StopAddress
                    };
                    let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                    sse.mxcsr = HexU64(u64::from(mxcsr));
                    sse.xmm[0] = od_testkit::memory::encode_bytes(
                        &lhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    scenario.fixture.subps_memory_rax_unmasked_controls =
                        Some(v2::AddpsMemoryRaxUnmaskedControlSnapshot {
                            cr4_osxmmexcpt: osxmmexcpt,
                            ..controls
                        });
                    scenario
                        .fixture
                        .memory
                        .iter_mut()
                        .find(|r| r.region_id == "data")
                        .unwrap()
                        .initial_bytes_hex = od_testkit::memory::encode_bytes(
                        &rhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    let mut memory =
                        od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture).unwrap();
                    let result = execute_fixture_v2(&scenario, &mut memory);
                    assert_eq!(
                        matches!(&result.outcome, v2::Outcome::Exception {}),
                        unmasked_pre || unmasked_post,
                        "SUBPS lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                        result.outcome
                    );
                    result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                        "SUBPS independent oracle mismatch for lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"));
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 41_472);
    }

    #[test]
    fn subps_memory_rax_unmasked_covers_rc_sticky_and_cross_lane_boundaries() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38am SUBPS unmasked schema");
        let controls = template.fixture.subps_memory_rax_unmasked_controls.unwrap();
        let one = 0x3f80_0000u32;
        let zero = 0u32;
        let sub = 1u32;
        let qnan = 0x7fc1_2345u32;
        let snan = 0x7f80_0001u32;
        let max = 0x7f7f_ffffu32;
        let mut vectors: Vec<([u32; 4], [u32; 4], bool, bool, bool)> = Vec::new();
        let mixed_lhs = [snan, sub, one, max];
        let mixed_rhs = [one, zero, 0x3380_0000, 0x7300_0000];
        for first in 0..4 {
            for second in 0..4 {
                if second == first {
                    continue;
                }
                for third in 0..4 {
                    if third == first || third == second {
                        continue;
                    }
                    let fourth = (0..4)
                        .find(|index| *index != first && *index != second && *index != third)
                        .unwrap();
                    let permutation = [first, second, third, fourth];
                    let mut lhs = [one; 4];
                    let mut rhs = [one; 4];
                    for lane in 0..4 {
                        lhs[lane] = mixed_lhs[permutation[lane]];
                        rhs[lane] = mixed_rhs[permutation[lane]];
                    }
                    vectors.push((lhs, rhs, true, true, true));
                }
            }
        }
        // Exact tiny result (DE only), cancellation (no events), halfway,
        // exponent gap, and overflow midpoint (OE+PE).
        vectors.push(([sub, 0, 0, 0], [0, 0, 0, 0], false, true, false));
        vectors.push(([one; 4], [0xbf80_0000; 4], false, false, false));
        vectors.push(([one; 4], [0x3300_0000, 0, 0, 0], false, false, true));
        vectors.push(([one; 4], [0x3280_0000, 0, 0, 0], false, false, true));
        vectors.push((
            [max, one, one, one],
            [0xff7f_ffff, 0, 0, 0],
            false,
            false,
            true,
        ));
        // Signed SNaN/QNaN selection in each lane and operand position.
        for lane in 0..4 {
            for reverse in [false, true] {
                let mut lhs = [one; 4];
                let mut rhs = [one; 4];
                let sign = if lane & 1 == 0 { 0x8000_0000 } else { 0 };
                if reverse {
                    lhs[lane] = qnan | sign;
                    rhs[lane] = snan | (sign ^ 0x8000_0000);
                } else {
                    lhs[lane] = snan | sign;
                    rhs[lane] = qnan | (sign ^ 0x8000_0000);
                }
                vectors.push((lhs, rhs, true, false, false));
            }
        }
        // QNaN alone does not raise IE, and it suppresses DE only in its own
        // lane even when the other same-lane operand is subnormal.
        for lane in 0..4 {
            let sign = if lane & 1 == 0 { 0x8000_0000 } else { 0 };
            let mut lhs = [one; 4];
            let mut rhs = [one; 4];
            lhs[lane] = qnan | sign;
            rhs[lane] = sub;
            vectors.push((lhs, rhs, false, false, false));
            let mut lhs = [one; 4];
            let mut rhs = [one; 4];
            lhs[lane] = sub;
            rhs[lane] = qnan | (sign ^ 0x8000_0000);
            vectors.push((lhs, rhs, false, false, false));
        }
        // Opposite-sign infinities subtract to a valid infinity while another
        // lane independently contributes DE.
        vectors.push((
            [0x7f80_0000, sub, one, one],
            [0xff80_0000, zero, one, one],
            false,
            true,
            false,
        ));
        // Same-sign infinities raise IE, which preempts an inexact event in
        // another lane.
        vectors.push((
            [0x7f80_0000, one, one, one],
            [0x7f80_0000, 0x3300_0000, one, one],
            true,
            false,
            true,
        ));
        // A same-lane NaN suppresses that lane's DE only; a denormal in another
        // lane still contributes the aggregate DE pre-event.
        vectors.push((
            [qnan, sub, one, one],
            [sub, zero, one, one],
            false,
            true,
            false,
        ));
        let mut cases = 0usize;
        for (vector_index, (lhs, rhs, invalid, denormal, precision)) in
            vectors.into_iter().enumerate()
        {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for masks in 0..16u32 {
                        let im = masks & 1;
                        let dm = (masks >> 1) & 1;
                        let zm = (masks >> 2) & 1;
                        let pm = (masks >> 3) & 1;
                        let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                        let unmasked_post = !unmasked_pre && precision && pm == 0;
                        let mxcsr = (im << 7)
                            | (dm << 8)
                            | (zm << 9)
                            | (1 << 10)
                            | (1 << 11)
                            | (pm << 12)
                            | (rc << 13)
                            | old_sticky;
                        for osxmmexcpt in [false, true] {
                            let mut scenario = template.clone();
                            scenario.fixture.case_id = format!(
                                "s2_38am_boundary_{vector_index}_{rc}_{old_sticky:02x}_{masks:x}_{osxmmexcpt}"
                            );
                            scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                            sse.mxcsr = HexU64(u64::from(mxcsr));
                            sse.xmm[0] = od_testkit::memory::encode_bytes(
                                &lhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            scenario.fixture.subps_memory_rax_unmasked_controls =
                                Some(v2::AddpsMemoryRaxUnmaskedControlSnapshot {
                                    cr4_osxmmexcpt: osxmmexcpt,
                                    ..controls
                                });
                            scenario
                                .fixture
                                .memory
                                .iter_mut()
                                .find(|r| r.region_id == "data")
                                .unwrap()
                                .initial_bytes_hex = od_testkit::memory::encode_bytes(
                                &rhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&scenario, &mut memory);
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                unmasked_pre || unmasked_post,
                                "SUBPS boundary vector {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                                result.outcome
                            );
                            result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                                "SUBPS oracle mismatch, boundary {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"));
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 48 * 4 * 64 * 16 * 2);
    }
    #[test]
    fn mulps_memory_rax_unmasked_covers_seven_class_mask_delivery_matrix() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ao MULPS unmasked schema");
        let controls = template.fixture.mulps_memory_rax_unmasked_controls.unwrap();
        // Neutral, IE, DE-only, PE-only, DE+PE, OE+PE, and UE+PE.
        let reps = [
            (0x3f80_0000u32, 0x3f80_0000u32, 0u8, false),
            (0x7f80_0001, 0x3f80_0000, 1, false),
            (0x0000_0001, 0x3f80_0000, 2, false),
            (0x4040_0000, 0x3eaa_aaab, 0, true),
            (0x0000_0003, 0x7f7f_ffff, 2, true),
            (0x7f7f_ffff, 0x4000_0000, 0, true),
            (0x0080_0000, 0x3f7f_ffff, 0, true),
        ];
        let mut cases = 0usize;
        for product in 0..7usize.pow(4) {
            let mut digits = [0usize; 4];
            let mut n = product;
            for digit in &mut digits {
                *digit = n % 7;
                n /= 7;
            }
            let lhs = digits.map(|i| reps[i].0);
            let rhs = digits.map(|i| reps[i].1);
            let invalid = digits.iter().any(|&i| reps[i].2 & 1 != 0);
            let denormal = digits.iter().any(|&i| reps[i].2 & 2 != 0);
            let precision = digits.iter().any(|&i| reps[i].3);
            for masks in 0..16u32 {
                let im = masks & 1;
                let dm = (masks >> 1) & 1;
                let zm = (masks >> 2) & 1;
                let pm = (masks >> 3) & 1;
                let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                let unmasked_post = !unmasked_pre && precision && pm == 0;
                let mxcsr = (im << 7) | (dm << 8) | (zm << 9) | (1 << 10) | (1 << 11) | (pm << 12);
                for osxmmexcpt in [false, true] {
                    let mut scenario = template.clone();
                    scenario.fixture.case_id =
                        format!("s2_38ao_class_matrix_{product}_{masks}_{osxmmexcpt}");
                    scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                        v2::ExpectedExit::Exception
                    } else {
                        v2::ExpectedExit::StopAddress
                    };
                    let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                    sse.mxcsr = HexU64(u64::from(mxcsr));
                    sse.xmm[0] = od_testkit::memory::encode_bytes(
                        &lhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    scenario.fixture.mulps_memory_rax_unmasked_controls =
                        Some(v2::MulpsMemoryRaxUnmaskedControlSnapshot {
                            cr4_osxmmexcpt: osxmmexcpt,
                            ..controls
                        });
                    scenario
                        .fixture
                        .memory
                        .iter_mut()
                        .find(|region| region.region_id == "data")
                        .unwrap()
                        .initial_bytes_hex = od_testkit::memory::encode_bytes(
                        &rhs.into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    let mut memory = od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture)
                        .unwrap_or_else(|error| panic!("MULPS schema for lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"));
                    let result = execute_fixture_v2(&scenario, &mut memory);
                    assert_eq!(
                        matches!(&result.outcome, v2::Outcome::Exception {}),
                        unmasked_pre || unmasked_post,
                        "MULPS lane classes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                        result.outcome
                    );
                    result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                        "MULPS independent oracle mismatch for lanes {digits:?}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"
                    ));
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 7usize.pow(4) * 16 * 2);
    }

    #[test]
    fn mulps_memory_rax_unmasked_covers_rounding_history_and_cross_lane_boundaries() {
        let template = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ao MULPS unmasked schema");
        let controls = template.fixture.mulps_memory_rax_unmasked_controls.unwrap();
        let one = 0x3f80_0000u32;
        let zero = 0u32;
        let min_subnormal = 1u32;
        let min_normal = 0x0080_0000u32;
        let below_one = 0x3f7f_ffffu32;
        let max = 0x7f7f_ffffu32;
        let qnan = 0x7fc1_2345u32;
        let snan = 0x7f80_0001u32;
        let infinity = 0x7f80_0000u32;
        let mut vectors: Vec<([u32; 4], [u32; 4], bool, bool, bool)> = Vec::new();
        // Exact tiny subnormal sets DE only; half-minsubnormal adds UE+PE.
        vectors.push(([min_subnormal, one, one, one], [one; 4], false, true, false));
        vectors.push((
            [min_subnormal, one, one, one],
            [0x3f00_0000, one, one, one],
            false,
            true,
            true,
        ));
        // The first product is tiny in WPR but rounds to minimum normal under RN;
        // the adjacent exact product is the non-underflowing boundary.
        vectors.push((
            [min_normal, min_normal, one, one],
            [below_one, one, one, one],
            false,
            false,
            true,
        ));
        vectors.push((
            [max, one, one, one],
            [0x4000_0000, one, one, one],
            false,
            false,
            true,
        ));
        // An unmasked SNaN in lane 0 preempts UE+PE from lane 1.
        vectors.push((
            [snan, min_normal, one, one],
            [one, below_one, one, one],
            true,
            false,
            true,
        ));
        // A QNaN suppresses only same-lane DE; lane 1 contributes DE and lane 2
        // contributes underflow. The event masks decide which event wins.
        vectors.push((
            [qnan, min_subnormal, min_normal, one],
            [min_subnormal, one, below_one, one],
            false,
            true,
            true,
        ));
        // Masked DE in one lane must not hide unmasked PE in another lane.
        vectors.push((
            [0x0000_0003, one, one, one],
            [max, 0x3eaa_aaab, one, one],
            false,
            true,
            true,
        ));
        // Original-destination NaN priority, SNaN quieting, signed payloads,
        // and 0×infinity invalid are all checked against raw result bits.
        vectors.push((
            [qnan | 0x8000_0000, snan, zero, one],
            [snan | 0x8000_0000, qnan | 0x8000_0000, infinity, one],
            true,
            false,
            false,
        ));
        // A normal p=24 midpoint: RN/RU round up; RD/RZ round down.
        vectors.push((
            [0x3f80_0001, one, one, one],
            [0x3fc0_0000, one, one, one],
            false,
            false,
            true,
        ));

        let mut cases = 0usize;
        for (vector_index, (lhs, rhs, invalid, denormal, precision)) in
            vectors.into_iter().enumerate()
        {
            for rc in 0..4u32 {
                for old_sticky in 0..64u32 {
                    for masks in 0..16u32 {
                        let im = masks & 1;
                        let dm = (masks >> 1) & 1;
                        let zm = (masks >> 2) & 1;
                        let pm = (masks >> 3) & 1;
                        let unmasked_pre = (invalid && im == 0) || (denormal && dm == 0);
                        let unmasked_post = !unmasked_pre && precision && pm == 0;
                        let mxcsr = (im << 7)
                            | (dm << 8)
                            | (zm << 9)
                            | (1 << 10)
                            | (1 << 11)
                            | (pm << 12)
                            | (rc << 13)
                            | old_sticky;
                        for osxmmexcpt in [false, true] {
                            let mut scenario = template.clone();
                            scenario.fixture.case_id = format!(
                                "s2_38ao_boundary_{vector_index}_{rc}_{old_sticky:02x}_{masks:x}_{osxmmexcpt}"
                            );
                            scenario.fixture.expected_exit = if unmasked_pre || unmasked_post {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let sse = scenario.fixture.initial_state.sse.as_mut().unwrap();
                            sse.mxcsr = HexU64(u64::from(mxcsr));
                            sse.xmm[0] = od_testkit::memory::encode_bytes(
                                &lhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            scenario.fixture.mulps_memory_rax_unmasked_controls =
                                Some(v2::MulpsMemoryRaxUnmaskedControlSnapshot {
                                    cr4_osxmmexcpt: osxmmexcpt,
                                    ..controls
                                });
                            scenario
                                .fixture
                                .memory
                                .iter_mut()
                                .find(|region| region.region_id == "data")
                                .unwrap()
                                .initial_bytes_hex = od_testkit::memory::encode_bytes(
                                &rhs.into_iter()
                                    .flat_map(u32::to_le_bytes)
                                    .collect::<Vec<_>>(),
                            );
                            let mut memory =
                                od_testkit::memory::FlatMemory::from_fixture(&scenario.fixture)
                                    .unwrap();
                            let result = execute_fixture_v2(&scenario, &mut memory);
                            if vector_index == 8 && pm == 1 {
                                let Observation::Available { value: snapshot } = &result.snapshot
                                else {
                                    panic!("normal midpoint result snapshot")
                                };
                                let xmm0 =
                                    v2::decode_bytes(&snapshot.state.sse.as_ref().unwrap().xmm[0])
                                        .unwrap();
                                let expected = match rc {
                                    0 | 2 => 0x3fc0_0002,
                                    1 | 3 => 0x3fc0_0001,
                                    _ => unreachable!(),
                                };
                                assert_eq!(
                                    u32::from_le_bytes(xmm0[..4].try_into().unwrap()),
                                    expected,
                                    "normal p=24 midpoint RC={rc}"
                                );
                            }
                            assert_eq!(
                                matches!(&result.outcome, v2::Outcome::Exception {}),
                                unmasked_pre || unmasked_post,
                                "MULPS boundary vector {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {:?}",
                                result.outcome
                            );
                            result.validate_for(&scenario).unwrap_or_else(|error| panic!(
                                "MULPS oracle mismatch, vector {vector_index}, RC={rc}, sticky={old_sticky:02x}, masks={masks:x}, OSXMMEXCPT={osxmmexcpt}: {error:?}"
                            ));
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 9 * 4 * 64 * 16 * 2);
    }

    #[test]
    fn mulps_memory_rax_unmasked_literal_fixtures_execute_and_validate() {
        let fixtures: [&[u8]; 6] = [
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_success_prior_ie.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_ie_unmasked_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_de_unmasked_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_pe_unmasked_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_masked_ue_pe_rounds_to_min_normal.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_noncanonical_fetch_precedes_gate.case.json"
            ),
        ];
        for bytes in fixtures {
            let loaded = v2::Fixture::from_json(bytes)
                .unwrap_or_else(|error| panic!("S2-38ao literal fixture schema: {error:?}"));
            let scenario = loaded.fixture.clone();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&scenario)
                .expect("S2-38ao fixture memory");
            let result = execute_fixture_v2(&loaded, &mut memory);
            result
                .validate_for(&loaded)
                .expect("S2-38ao literal fixture result");
        }
    }

    #[test]
    fn mulps_memory_rax_unmasked_result_tampering_is_rejected() {
        let loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_success_prior_ie.case.json"
        ))
        .expect("S2-38ao success fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let baseline = execute_fixture_v2(&loaded, &mut memory);
        baseline
            .validate_for(&loaded)
            .expect("baseline MULPS result");

        let mut tampered = baseline.clone();
        tampered.instructions_executed = Observation::Available { value: HexU64(0) };
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "retirement tampering"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0] = "00000000000000000000000000000000".into();
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "XMM result tampering"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().mxcsr = HexU64(0x1f80);
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "MXCSR status tampering"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot
            .mulps_memory_rax_unmasked_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = false;
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "control echo tampering"
        );

        let loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ao IE fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let mut fault = execute_fixture_v2(&loaded, &mut memory);
        fault.validate_for(&loaded).expect("baseline IE exception");
        let Observation::Available { value: snapshot } = &mut fault.snapshot else {
            panic!("exception snapshot")
        };
        let Observation::Available {
            value: Some(exception),
        } = &mut snapshot.exception
        else {
            panic!("exception metadata")
        };
        exception.vector = 6;
        assert!(
            fault.validate_for(&loaded).is_err(),
            "exception metadata tampering"
        );
    }

    #[test]
    fn mulps_memory_rax_unmasked_schema_rejects_profile_tampering() {
        let base = serde_json::from_slice::<serde_json::Value>(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ao_mulps_m128_success_prior_ie.case.json"
        ))
        .unwrap();
        let rejects = |value: serde_json::Value, label: &str| {
            assert!(
                v2::Fixture::from_json(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{label}"
            );
        };
        let mut value = base.clone();
        value["mulps_memory_rax_unmasked_controls"] = serde_json::Value::Null;
        rejects(value, "missing required controls");
        let mut value = base.clone();
        value["memory"][0]["initial_bytes_hex"] = serde_json::json!("0f5901");
        rejects(value, "non-exact instruction bytes");
        let mut value = base.clone();
        value["memory"][1]["permissions"]["write"] = serde_json::json!(true);
        rejects(value, "writable source mapping");
        let mut value = base.clone();
        value["initial_state"]["sse"]["mxcsr"] = serde_json::json!("0x0000000000011f80");
        rejects(value, "reserved MXCSR bits");
        let mut value = base;
        value["mulps_controls"] = serde_json::json!({
            "sse_available": true,
            "cr0_em": false,
            "cr0_ts": false,
            "cr4_osfxsr": true,
            "cr4_osxmmexcpt": true
        });
        rejects(value, "cross-profile masked controls");
    }

    #[test]
    fn addps_memory_rax_unmasked_result_tampering_is_rejected() {
        let mut loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ak_addps_m128_success_prior_ie.case.json"
        ))
        .expect("S2-38ak success fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let baseline = execute_fixture_v2(&loaded, &mut memory);
        baseline
            .validate_for(&loaded)
            .expect("baseline ADDPS result");

        let mut tampered = baseline.clone();
        tampered.instructions_executed = Observation::Available { value: HexU64(0) };
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "retirement tampering"
        );

        let mut alternate_backend = baseline.clone();
        alternate_backend.backend = od_testkit::result::Backend::Jit;
        assert!(
            alternate_backend.validate_for(&loaded).is_err(),
            "non-interpreter backend admission"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0] = "00000000000000000000000000000000".into();
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "XMM result tampering"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().mxcsr = HexU64(0x1f80);
        assert!(tampered.validate_for(&loaded).is_err(), "status tampering");

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot
            .addps_memory_rax_unmasked_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = false;
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "control echo tampering"
        );

        loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ak_addps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38ak IE fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let mut fault = execute_fixture_v2(&loaded, &mut memory);
        fault.validate_for(&loaded).expect("baseline IE exception");
        let Observation::Available { value: snapshot } = &mut fault.snapshot else {
            panic!("snapshot")
        };
        let Observation::Available {
            value: Some(exception),
        } = &mut snapshot.exception
        else {
            panic!("exception snapshot")
        };
        exception.vector = 6;
        assert!(
            fault.validate_for(&loaded).is_err(),
            "exception vector tampering"
        );
    }

    #[test]
    fn addps_memory_rax_unmasked_schema_rejects_profile_tampering() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ak_addps_m128_success_prior_ie.case.json"
        ))
        .expect("S2-38ak schema");
        let base: serde_json::Value =
            serde_json::from_slice(&fixture.fixture.to_json().unwrap()).unwrap();
        let rejects = |value: serde_json::Value, reason: &str| {
            let bytes = serde_json::to_vec(&value).unwrap();
            assert!(
                v2::Fixture::from_json(&bytes).is_err(),
                "must reject {reason}"
            );
        };

        let mut value = base.clone();
        value
            .as_object_mut()
            .unwrap()
            .remove("addps_memory_rax_unmasked_controls");
        rejects(value, "missing required controls");

        let mut value = base.clone();
        value["unexpected_field"] = serde_json::json!(true);
        rejects(value, "unknown schema field");

        let mut value = base.clone();
        value["memory"][0]["initial_bytes_hex"] = serde_json::json!("0f5801");
        rejects(value, "non-exact instruction bytes");

        let mut value = base.clone();
        value["memory"][1]["permissions"]["write"] = serde_json::json!(true);
        rejects(value, "writable source mapping");

        let mut value = base;
        value["initial_state"]["sse"]["mxcsr"] = serde_json::json!("0x0000000000011f80");
        rejects(value, "reserved MXCSR bits");
    }

    #[test]
    fn subps_memory_rax_unmasked_result_tampering_is_rejected() {
        let mut loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_success_prior_ie.case.json"
        ))
        .expect("S2-38am success fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let baseline = execute_fixture_v2(&loaded, &mut memory);
        baseline
            .validate_for(&loaded)
            .expect("baseline SUBPS result");

        let mut tampered = baseline.clone();
        tampered.instructions_executed = Observation::Available { value: HexU64(0) };
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "retirement tampering"
        );

        let mut alternate_backend = baseline.clone();
        alternate_backend.backend = od_testkit::result::Backend::Jit;
        assert!(
            alternate_backend.validate_for(&loaded).is_err(),
            "non-interpreter backend admission"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0] = "00000000000000000000000000000000".into();
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "XMM result tampering"
        );

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot.state.sse.as_mut().unwrap().mxcsr = HexU64(0x1f80);
        assert!(tampered.validate_for(&loaded).is_err(), "status tampering");

        let mut tampered = baseline.clone();
        let Observation::Available { value: snapshot } = &mut tampered.snapshot else {
            panic!("snapshot")
        };
        snapshot
            .subps_memory_rax_unmasked_controls
            .as_mut()
            .unwrap()
            .cr4_osxmmexcpt = false;
        assert!(
            tampered.validate_for(&loaded).is_err(),
            "control echo tampering"
        );

        loaded = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_ie_unmasked_xm.case.json"
        ))
        .expect("S2-38am IE fixture");
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
        let mut fault = execute_fixture_v2(&loaded, &mut memory);
        fault.validate_for(&loaded).expect("baseline IE exception");
        let Observation::Available { value: snapshot } = &mut fault.snapshot else {
            panic!("snapshot")
        };
        let Observation::Available {
            value: Some(exception),
        } = &mut snapshot.exception
        else {
            panic!("exception snapshot")
        };
        exception.vector = 6;
        assert!(
            fault.validate_for(&loaded).is_err(),
            "exception vector tampering"
        );
    }

    #[test]
    fn subps_memory_rax_unmasked_schema_rejects_profile_tampering() {
        let fixture = v2::Fixture::from_json(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_success_prior_ie.case.json"
        ))
        .expect("S2-38am schema");
        let base: serde_json::Value =
            serde_json::from_slice(&fixture.fixture.to_json().unwrap()).unwrap();
        let rejects = |value: serde_json::Value, reason: &str| {
            let bytes = serde_json::to_vec(&value).unwrap();
            assert!(
                v2::Fixture::from_json(&bytes).is_err(),
                "must reject {reason}"
            );
        };

        let mut value = base.clone();
        value
            .as_object_mut()
            .unwrap()
            .remove("subps_memory_rax_unmasked_controls");
        rejects(value, "missing required controls");

        let mut value = base.clone();
        value["unexpected_field"] = serde_json::json!(true);
        rejects(value, "unknown schema field");

        let mut value = base.clone();
        value["memory"][0]["initial_bytes_hex"] = serde_json::json!("0f5c01");
        rejects(value, "non-exact instruction bytes");

        let mut value = base.clone();
        value["memory"][1]["permissions"]["write"] = serde_json::json!(true);
        rejects(value, "writable source mapping");

        let mut value = base;
        value["initial_state"]["sse"]["mxcsr"] = serde_json::json!("0x0000000000011f80");
        rejects(value, "reserved MXCSR bits");
    }

    #[test]
    fn subps_memory_rax_unmasked_literal_fixtures_execute_and_validate() {
        let fixtures: [&[u8]; 6] = [
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_ie_unmasked_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_de_unmasked_ud.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_pe_unmasked_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_ie_preempts_unmasked_pe.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_success_prior_ie.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38am_subps_m128_noncanonical_fetch_precedes_gate.case.json"
            ),
        ];
        for bytes in fixtures {
            let loaded = v2::Fixture::from_json(bytes).expect("S2-38am literal fixture schema");
            let scenario = loaded.fixture.clone();
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&scenario)
                .expect("S2-38am fixture memory");
            let result = execute_fixture_v2(&loaded, &mut memory);
            result
                .validate_for(&loaded)
                .expect("S2-38am literal fixture result");
        }
    }

    #[test]
    fn addpd_memory_unmasked_covers_event_product_and_full_boundary_histories() {
        use od_testkit::v2::{AddpdMemoryRaxUnmaskedControlSnapshot, Profile};

        let mut base = Fixture::from_json(ADDPD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        base.profile = Profile::LongAddpdMemoryUnmaskedRaxV1;
        base.addpd_controls = None;
        base.addpd_memory_rax_unmasked_controls = Some(AddpdMemoryRaxUnmaskedControlSnapshot {
            sse2_available: true,
            cr0_em: false,
            cr0_ts: false,
            cr4_osfxsr: true,
            cr4_osxmmexcpt: true,
        });

        // Fixed RC=nearest and zero old sticky bits: 6^2 event representatives
        // × IM/DM/ZM/PM × both SIMD exception-delivery mappings.
        let reps: [(&str, u64, u64, bool, bool, bool); 6] = [
            (
                "neutral",
                0x3ff0_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "ie",
                0x7ff0_0000_0000_0000,
                0xfff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            ("de", 1, 0, false, true, false),
            (
                "pe",
                0x3ff0_0000_0000_0000,
                0x3ca0_0000_0000_0000,
                false,
                false,
                true,
            ),
            ("de_pe", 1, 0x3ff0_0000_0000_0000, false, true, true),
            (
                "oe_pe",
                0x7fef_ffff_ffff_ffff,
                0x7fef_ffff_ffff_ffff,
                false,
                false,
                true,
            ),
        ];
        let mut checks = 0usize;
        for (lane0_name, lane0_lhs, lane0_rhs, lane0_ie, lane0_de, lane0_pe) in reps {
            for (lane1_name, lane1_lhs, lane1_rhs, lane1_ie, lane1_de, lane1_pe) in reps {
                let lhs = [lane0_lhs, lane1_lhs];
                let rhs = [lane0_rhs, lane1_rhs];
                for mask_bits in 0u32..16 {
                    for osxmmexcpt in [false, true] {
                        let mut fixture = base.clone();
                        fixture.case_id = format!(
                            "s2_38al_event_{lane0_name}_{lane1_name}_m{mask_bits}_os{}",
                            u8::from(osxmmexcpt),
                        );
                        fixture.memory[1].initial_bytes_hex = rhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        let mut mxcsr = 0x0c00u32;
                        for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                            if mask_bits & (1 << index) != 0 {
                                mxcsr |= 1 << bit;
                            }
                        }
                        fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                            HexU64(u64::from(mxcsr));
                        fixture
                            .addpd_memory_rax_unmasked_controls
                            .as_mut()
                            .unwrap()
                            .cr4_osxmmexcpt = osxmmexcpt;
                        let has_ie = lane0_ie || lane1_ie;
                        let has_de = lane0_de || lane1_de;
                        let has_pe = lane0_pe || lane1_pe;
                        let unmasked_pre =
                            has_ie && mask_bits & 1 == 0 || has_de && mask_bits & 2 == 0;
                        let should_fault =
                            unmasked_pre || !unmasked_pre && has_pe && mask_bits & 8 == 0;
                        fixture.expected_exit = if should_fault {
                            v2::ExpectedExit::Exception
                        } else {
                            v2::ExpectedExit::StopAddress
                        };
                        let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                        let result = execute_fixture_v2(&loaded, &mut memory);
                        assert_eq!(result.backend, Backend::Interpreter);
                        result.validate_for(&loaded).unwrap_or_else(|error| {
                            panic!("{lane0_name}+{lane1_name} masks={mask_bits:#x} osxmmexcpt={osxmmexcpt}: {error}")
                        });
                        assert_eq!(
                            matches!(result.outcome, Outcome::Exception {}),
                            should_fault
                        );
                        let Observation::Available { value: snapshot } = &result.snapshot else {
                            panic!("missing ADDPD snapshot")
                        };
                        let (_, ie, de, oe, ue, pe) =
                            v2::independent_addpd_for_test(lhs, rhs, mxcsr);
                        let expected_flags = u32::from(ie)
                            | (u32::from(de) << 1)
                            | (u32::from(oe) << 3)
                            | (u32::from(ue) << 4)
                            | (u32::from(pe) << 5);
                        assert_eq!(
                            snapshot.state.sse.as_ref().unwrap().mxcsr.get() & 0x3f,
                            u64::from(expected_flags)
                        );
                        assert_eq!(
                            snapshot.state.rip,
                            if should_fault {
                                fixture.initial_state.rip
                            } else {
                                HexU64(fixture.initial_state.rip.get() + 4)
                            }
                        );
                        if should_fault {
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().xmm[0],
                                fixture.initial_state.sse.as_ref().unwrap().xmm[0]
                            );
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(0) }
                            );
                            let Observation::Available {
                                value: Some(exception),
                            } = &snapshot.exception
                            else {
                                panic!("missing SIMD exception")
                            };
                            assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                        } else {
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(1) }
                            );
                        }
                        checks += 1;
                    }
                }
            }
        }
        assert_eq!(checks, 1_152);

        // Selected cross-lane and boundary pairs span every RC, six prior
        // sticky flags, all IM/DM/ZM/PM combinations, and both deliveries.
        let qnan_pos = 0x7ff8_1234_5678_9abc;
        let qnan_neg = 0xfff8_1234_5678_9abc;
        let snan_pos = 0x7ff0_1234_5678_9abc;
        let snan_neg = 0xfff0_1234_5678_9abc;
        let one = 0x3ff0_0000_0000_0000;
        let max = 0x7fef_ffff_ffff_ffff;
        let vectors: [(&str, [u64; 2], [u64; 2]); 14] = [
            (
                "ie_de",
                [0x7ff0_0000_0000_0000, 1],
                [0xfff0_0000_0000_0000, 0],
            ),
            (
                "pre_ie_suppresses_oe_pe",
                [0x7ff0_0000_0000_0000, max],
                [0xfff0_0000_0000_0000, max],
            ),
            (
                "masked_de_unmasked_pe",
                [1, one],
                [0, 0x3ca0_0000_0000_0000],
            ),
            (
                "ie_de_permuted",
                [1, 0x7ff0_0000_0000_0000],
                [0, 0xfff0_0000_0000_0000],
            ),
            ("qnan_pos_lhs", [qnan_pos, one], [one, one]),
            ("qnan_neg_rhs", [one, one], [qnan_neg, one]),
            ("snan_pos_lhs", [snan_pos, one], [one, one]),
            ("snan_neg_rhs", [one, one], [snan_neg, one]),
            ("snan_neg_lhs", [snan_neg, one], [one, one]),
            ("qnan_pos_rhs", [one, one], [qnan_pos, one]),
            ("exact_tiny", [1, 0], [0, 0]),
            ("cancellation", [one, 0xbff0_0000_0000_0000], [one, one]),
            ("halfway_and_gap", [one, one], [0x3ca0_0000_0000_0000, 1]),
            (
                "overflow_midpoint",
                [max, one],
                [0x7c90_0000_0000_0000, one],
            ),
        ];
        checks = 0;
        for (name, lhs, rhs) in vectors {
            for rc in 0u32..4 {
                for old_sticky in 0u32..64 {
                    for mask_bits in 0u32..16 {
                        for osxmmexcpt in [false, true] {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38al_{name}_rc{rc}_s{old_sticky:02x}_m{mask_bits}_os{}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                                .into_iter()
                                .flat_map(u64::to_le_bytes)
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            fixture.memory[1].initial_bytes_hex = rhs
                                .into_iter()
                                .flat_map(u64::to_le_bytes)
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let mut mxcsr = 0x0c00 | (rc << 13) | old_sticky;
                            for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                                if mask_bits & (1 << index) != 0 {
                                    mxcsr |= 1 << bit;
                                }
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .addpd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let (_, ie, de, _, _, pe) =
                                v2::independent_addpd_for_test(lhs, rhs, mxcsr);
                            let pre = ie && mxcsr & (1 << 7) == 0 || de && mxcsr & (1 << 8) == 0;
                            let should_fault = pre || !pre && pe && mxcsr & (1 << 12) == 0;
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            result.validate_for(&loaded).unwrap_or_else(|error| panic!("{name}, RC={rc}, sticky={old_sticky:#x}, masks={mask_bits:#x}, OSXMMEXCPT={osxmmexcpt}: {error}"));
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault
                            );
                            checks += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checks, vectors.len() * 4 * 64 * 16 * 2);
    }

    #[test]
    fn subpd_memory_unmasked_covers_event_product_and_full_boundary_histories() {
        use od_testkit::v2::{Profile, SubpdMemoryRaxUnmaskedControlSnapshot};

        let mut base = Fixture::from_json(ADDPD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        base.profile = Profile::LongSubpdMemoryUnmaskedRaxV1;
        base.addpd_controls = None;
        base.addpd_memory_rax_unmasked_controls = None;
        base.subpd_controls = None;
        base.memory[0].initial_bytes_hex = "660f5c00".into();
        base.subpd_memory_rax_unmasked_controls = Some(SubpdMemoryRaxUnmaskedControlSnapshot {
            sse2_available: true,
            cr0_em: false,
            cr0_ts: false,
            cr4_osfxsr: true,
            cr4_osxmmexcpt: true,
        });

        // Fixed RC=nearest and zero old sticky bits: 6^2 event representatives
        // × IM/DM/ZM/PM × both SIMD exception-delivery mappings.
        let reps: [(&str, u64, u64, bool, bool, bool); 6] = [
            (
                "neutral",
                0x3ff0_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                false,
                false,
                false,
            ),
            (
                "ie",
                0x7ff0_0000_0000_0000,
                0x7ff0_0000_0000_0000,
                true,
                false,
                false,
            ),
            ("de", 1, 0, false, true, false),
            (
                "pe",
                0x3ff0_0000_0000_0000,
                0x3c90_0000_0000_0000,
                false,
                false,
                true,
            ),
            ("de_pe", 1, 0x3ff0_0000_0000_0000, false, true, true),
            (
                "oe_pe",
                0x7fef_ffff_ffff_ffff,
                0xffef_ffff_ffff_ffff,
                false,
                false,
                true,
            ),
        ];
        let mut checks = 0usize;
        for (lane0_name, lane0_lhs, lane0_rhs, lane0_ie, lane0_de, lane0_pe) in reps {
            for (lane1_name, lane1_lhs, lane1_rhs, lane1_ie, lane1_de, lane1_pe) in reps {
                let lhs = [lane0_lhs, lane1_lhs];
                let rhs = [lane0_rhs, lane1_rhs];
                for mask_bits in 0u32..16 {
                    for osxmmexcpt in [false, true] {
                        let mut fixture = base.clone();
                        fixture.case_id = format!(
                            "s2_38an_event_{lane0_name}_{lane1_name}_m{mask_bits}_os{}",
                            u8::from(osxmmexcpt),
                        );
                        fixture.memory[1].initial_bytes_hex = rhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        let mut mxcsr = 0x0c00u32;
                        for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                            if mask_bits & (1 << index) != 0 {
                                mxcsr |= 1 << bit;
                            }
                        }
                        fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                            HexU64(u64::from(mxcsr));
                        fixture
                            .subpd_memory_rax_unmasked_controls
                            .as_mut()
                            .unwrap()
                            .cr4_osxmmexcpt = osxmmexcpt;
                        let has_ie = lane0_ie || lane1_ie;
                        let has_de = lane0_de || lane1_de;
                        let has_pe = lane0_pe || lane1_pe;
                        let unmasked_pre =
                            has_ie && mask_bits & 1 == 0 || has_de && mask_bits & 2 == 0;
                        let should_fault =
                            unmasked_pre || !unmasked_pre && has_pe && mask_bits & 8 == 0;
                        fixture.expected_exit = if should_fault {
                            v2::ExpectedExit::Exception
                        } else {
                            v2::ExpectedExit::StopAddress
                        };
                        let loaded = Fixture::from_json(&fixture.to_json().unwrap_or_else(|error| panic!("serialize {lane0_name}+{lane1_name} mask={mask_bits}: {error:?}"))).unwrap_or_else(|error| panic!("{lane0_name}+{lane1_name} mask={mask_bits}: {error:?}"));
                        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                        let result = execute_fixture_v2(&loaded, &mut memory);
                        assert_eq!(result.backend, Backend::Interpreter);
                        result.validate_for(&loaded).unwrap_or_else(|error| {
                            panic!("{lane0_name}+{lane1_name} masks={mask_bits:#x} osxmmexcpt={osxmmexcpt}: {error}")
                        });
                        assert_eq!(
                            matches!(result.outcome, Outcome::Exception {}),
                            should_fault
                        );
                        let Observation::Available { value: snapshot } = &result.snapshot else {
                            panic!("missing SUBPD snapshot")
                        };
                        let (_, ie, de, oe, ue, pe) =
                            v2::independent_subpd_for_test(lhs, rhs, mxcsr);
                        let expected_flags = u32::from(ie)
                            | (u32::from(de) << 1)
                            | (u32::from(oe) << 3)
                            | (u32::from(ue) << 4)
                            | (u32::from(pe) << 5);
                        assert_eq!(
                            snapshot.state.sse.as_ref().unwrap().mxcsr.get() & 0x3f,
                            u64::from(expected_flags)
                        );
                        assert_eq!(
                            snapshot.state.rip,
                            if should_fault {
                                fixture.initial_state.rip
                            } else {
                                HexU64(fixture.initial_state.rip.get() + 4)
                            }
                        );
                        if should_fault {
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().xmm[0],
                                fixture.initial_state.sse.as_ref().unwrap().xmm[0]
                            );
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(0) }
                            );
                            let Observation::Available {
                                value: Some(exception),
                            } = &snapshot.exception
                            else {
                                panic!("missing SIMD exception")
                            };
                            assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                        } else {
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(1) }
                            );
                        }
                        checks += 1;
                    }
                }
            }
        }
        assert_eq!(checks, 1_152);

        // Selected cross-lane and boundary pairs span every RC, six prior
        // sticky flags, all IM/DM/ZM/PM combinations, and both deliveries.
        let qnan_pos = 0x7ff8_1234_5678_9abc;
        let qnan_neg = 0xfff8_1234_5678_9abc;
        let snan_pos = 0x7ff0_1234_5678_9abc;
        let snan_neg = 0xfff0_1234_5678_9abc;
        let one = 0x3ff0_0000_0000_0000;
        let max = 0x7fef_ffff_ffff_ffff;
        let vectors: [(&str, [u64; 2], [u64; 2]); 48] = [
            (
                "ie_de",
                [0x7ff0_0000_0000_0000, 1],
                [0x7ff0_0000_0000_0000, 0],
            ),
            (
                "pre_ie_suppresses_oe_pe",
                [0x7ff0_0000_0000_0000, max],
                [0x7ff0_0000_0000_0000, 0xffef_ffff_ffff_ffff],
            ),
            (
                "masked_de_unmasked_pe",
                [1, one],
                [0, 0x3c90_0000_0000_0000],
            ),
            (
                "ie_de_permuted",
                [1, 0x7ff0_0000_0000_0000],
                [0, 0x7ff0_0000_0000_0000],
            ),
            ("qnan_pos_lhs", [qnan_pos, one], [one, one]),
            ("qnan_neg_rhs", [one, one], [qnan_neg, one]),
            ("snan_pos_lhs", [snan_pos, one], [one, one]),
            ("snan_neg_rhs", [one, one], [snan_neg, one]),
            ("snan_neg_lhs", [snan_neg, one], [one, one]),
            ("qnan_pos_rhs", [one, one], [qnan_pos, one]),
            ("exact_tiny", [1, 0], [0, 0]),
            ("cancellation", [one, 0xbff0_0000_0000_0000], [one, one]),
            ("halfway_and_gap", [one, one], [0x3c90_0000_0000_0000, 1]),
            (
                "overflow_midpoint",
                [max, one],
                [0xfc90_0000_0000_0000, one],
            ),
            ("both_qnan_lhs_priority", [qnan_neg, one], [qnan_pos, one]),
            ("both_snan_lhs_priority", [snan_neg, one], [snan_pos, one]),
            ("nan_lhs_subnormal_rhs", [qnan_pos, one], [1, one]),
            ("nan_rhs_subnormal_lhs", [1, one], [qnan_neg, one]),
            (
                "positive_infinities_opposite",
                [0x7ff0_0000_0000_0000, one],
                [0xfff0_0000_0000_0000, one],
            ),
            (
                "negative_infinities_opposite",
                [0xfff0_0000_0000_0000, one],
                [0x7ff0_0000_0000_0000, one],
            ),
            (
                "same_positive_infinity_invalid",
                [0x7ff0_0000_0000_0000, one],
                [0x7ff0_0000_0000_0000, one],
            ),
            (
                "same_negative_infinity_invalid",
                [0xfff0_0000_0000_0000, one],
                [0xfff0_0000_0000_0000, one],
            ),
            ("positive_zero_cancel", [0, one], [0, one]),
            ("minsub_exact", [1, 0], [0, 0]),
            (
                "minnormal_minus_maxsub",
                [0x0010_0000_0000_0000, 0],
                [0x000f_ffff_ffff_ffff, 0],
            ),
            ("normal_gap_adjacent", [one, 0], [0x3fefffffffffffff, 0]),
            (
                "halfway_odd",
                [0x3ff0000000000001, 0],
                [0x3ca0000000000000, 0],
            ),
            (
                "halfway_negative",
                [0xbff0000000000000, 0],
                [0x3ca0000000000000, 0],
            ),
            ("near_halfway_above", [one, 0], [0x3ca0000000000001, 0]),
            ("near_halfway_below", [one, 0], [0x3c9fffffffffffff, 0]),
            ("tiny_exponent_gap", [0x0010000000000000, 0], [1, 0]),
            ("wide_exponent_gap", [0x7fe0000000000000, 0], [1, 0]),
            (
                "de_pe_permuted",
                [one, 1],
                [0x3ca0000000000000, 0x3ff0000000000000],
            ),
            ("positive_overflow", [max, 0], [0xbfefffffffffffff, 0]),
            (
                "negative_overflow",
                [0xffefffffffffffff, 0],
                [0x3fefffffffffffff, 0],
            ),
            ("snan_with_de_other_lane", [1, snan_pos], [0, one]),
            ("qnan_with_de_other_lane", [qnan_neg, 1], [one, 0]),
            ("de_lane0_pe_lane1", [1, one], [0, 0x3c90000000000000]),
            ("pe_lane0_de_lane1", [one, 1], [0x3c90000000000000, 0]),
            (
                "invalid_plus_overflow",
                [0x7ff0000000000000, max],
                [0x7ff0000000000000, 0xbc90000000000000],
            ),
            ("ie_de_pe_all", [snan_neg, 1], [qnan_pos, 0]),
            (
                "asymmetric_nan_payloads",
                [0xfff0123456789abc, 0x7ff8123456789abc],
                [0x7ff8fedcba987654, 0xfff0fedcba987654],
            ),
            (
                "signed_zero_lane_swap",
                [0, 0x8000000000000000],
                [0x8000000000000000, 0],
            ),
            (
                "subnormal_rhs_and_infinity_other",
                [1, 0x7ff0000000000000],
                [0, 0x7ff0000000000000],
            ),
            ("nan_rhs_priority_sign", [one, 0], [0xfff0123456789abc, 0]),
            (
                "nan_lhs_priority_sign",
                [0xfff0123456789abc, 0],
                [0x7ff8fedcba987654, 0],
            ),
            (
                "large_gap_sign_lane_swap",
                [0x7fefffffffffffff, 0xbfefffffffffffff],
                [1, 0x3ca0000000000000],
            ),
            (
                "overflow_and_ie_lane_swap",
                [max, 0x7ff0000000000000],
                [0xbc90000000000000, 0x7ff0000000000000],
            ),
        ];
        checks = 0;
        for (name, lhs, rhs) in vectors {
            for rc in 0u32..4 {
                for old_sticky in 0u32..64 {
                    for mask_bits in 0u32..16 {
                        for osxmmexcpt in [false, true] {
                            let mut fixture = base.clone();
                            fixture.case_id = format!(
                                "s2_38an_{name}_rc{rc}_s{old_sticky:02x}_m{mask_bits}_os{}",
                                u8::from(osxmmexcpt)
                            );
                            fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                                .into_iter()
                                .flat_map(u64::to_le_bytes)
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            fixture.memory[1].initial_bytes_hex = rhs
                                .into_iter()
                                .flat_map(u64::to_le_bytes)
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let mut mxcsr = 0x0c00 | (rc << 13) | old_sticky;
                            for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                                if mask_bits & (1 << index) != 0 {
                                    mxcsr |= 1 << bit;
                                }
                            }
                            fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                HexU64(u64::from(mxcsr));
                            fixture
                                .subpd_memory_rax_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let (_, ie, de, _, _, pe) =
                                v2::independent_subpd_for_test(lhs, rhs, mxcsr);
                            let pre = ie && mxcsr & (1 << 7) == 0 || de && mxcsr & (1 << 8) == 0;
                            let should_fault = pre || !pre && pe && mxcsr & (1 << 12) == 0;
                            fixture.expected_exit = if should_fault {
                                v2::ExpectedExit::Exception
                            } else {
                                v2::ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            result.validate_for(&loaded).unwrap_or_else(|error| panic!("{name}, RC={rc}, sticky={old_sticky:#x}, masks={mask_bits:#x}, OSXMMEXCPT={osxmmexcpt}: {error}"));
                            assert_eq!(
                                matches!(result.outcome, Outcome::Exception {}),
                                should_fault
                            );
                            checks += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checks, vectors.len() * 4 * 64 * 16 * 2);
    }

    #[test]
    fn mulpd_memory_unmasked_covers_event_product_and_full_boundary_histories() {
        use od_testkit::v2::{MulpdMemoryRaxUnmaskedControlSnapshot, Profile};

        let mut base = Fixture::from_json(MULPD_UNMASKED_MATRIX_BASE)
            .unwrap()
            .fixture;
        base.profile = Profile::LongMulpdMemoryUnmaskedRaxV1;
        base.mulpd_controls = None;
        base.mulpd_memory_rax_unmasked_controls = Some(MulpdMemoryRaxUnmaskedControlSnapshot {
            sse2_available: true,
            cr0_em: false,
            cr0_ts: false,
            cr4_osfxsr: true,
            cr4_osxmmexcpt: true,
        });

        // Seven event representatives per lane include UE+PE and exercise
        // every pair with the four exception masks and both delivery routes.
        let one = 0x3ff0_0000_0000_0000u64;
        let reps: [(&str, u64, u64); 7] = [
            ("neutral", one, one),
            ("ie", 0x7ff0_0000_0000_0001, one),
            ("de", 1, one),
            ("pe", 0x3ff0_0000_0000_0001, 0x3ff0_0000_0000_0001),
            ("de_pe", 1, 0x3ff0_0000_0000_0001),
            ("ue_pe", 0x0010_0000_0000_0000, 0x3fefffffffffffff),
            ("oe_pe", 0x7fefffffffffffff, 0x4000_0000_0000_0000),
        ];
        let mut checks = 0usize;
        for (lane0_name, lane0_lhs, lane0_rhs) in reps {
            for (lane1_name, lane1_lhs, lane1_rhs) in reps {
                let lhs = [lane0_lhs, lane1_lhs];
                let rhs = [lane0_rhs, lane1_rhs];
                for mask_bits in 0u32..16 {
                    for osxmmexcpt in [false, true] {
                        let mut fixture = base.clone();
                        fixture.case_id = format!(
                            "s2_38ap_event_{lane0_name}_{lane1_name}_m{mask_bits}_os{}",
                            u8::from(osxmmexcpt),
                        );
                        fixture.memory[1].initial_bytes_hex = rhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                            .into_iter()
                            .flat_map(u64::to_le_bytes)
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        let mut mxcsr = 0x0c00u32;
                        for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                            if mask_bits & (1 << index) != 0 {
                                mxcsr |= 1 << bit;
                            }
                        }
                        fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                            HexU64(u64::from(mxcsr));
                        fixture
                            .mulpd_memory_rax_unmasked_controls
                            .as_mut()
                            .unwrap()
                            .cr4_osxmmexcpt = osxmmexcpt;
                        let (_, ie, de, _, _, pe) = v2::independent_mulpd_for_test(lhs, rhs, mxcsr);
                        let pre = ie && mxcsr & (1 << 7) == 0 || de && mxcsr & (1 << 8) == 0;
                        let should_fault = pre || !pre && pe && mxcsr & (1 << 12) == 0;
                        fixture.expected_exit = if should_fault {
                            v2::ExpectedExit::Exception
                        } else {
                            v2::ExpectedExit::StopAddress
                        };
                        let loaded = Fixture::from_json(&fixture.to_json().unwrap_or_else(|error| {
                            panic!("serialize {lane0_name}+{lane1_name} mask={mask_bits}: {error:?}")
                        }))
                        .unwrap_or_else(|error| {
                            panic!("{lane0_name}+{lane1_name} mask={mask_bits}: {error:?}")
                        });
                        let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                        let result = execute_fixture_v2(&loaded, &mut memory);
                        assert_eq!(result.backend, Backend::Interpreter);
                        result.validate_for(&loaded).unwrap_or_else(|error| {
                            panic!("{lane0_name}+{lane1_name} masks={mask_bits:#x} osxmmexcpt={osxmmexcpt}: {error}")
                        });
                        assert_eq!(
                            matches!(result.outcome, Outcome::Exception {}),
                            should_fault
                        );
                        let Observation::Available { value: snapshot } = &result.snapshot else {
                            panic!("missing MULPD snapshot")
                        };
                        let (_, ie, de, oe, ue, pe) =
                            v2::independent_mulpd_for_test(lhs, rhs, mxcsr);
                        let expected_flags = u32::from(ie)
                            | (u32::from(de) << 1)
                            | (u32::from(oe) << 3)
                            | (u32::from(ue) << 4)
                            | (u32::from(pe) << 5);
                        assert_eq!(
                            snapshot.state.sse.as_ref().unwrap().mxcsr.get() & 0x3f,
                            u64::from(expected_flags)
                        );
                        assert_eq!(
                            snapshot.state.rip,
                            if should_fault {
                                fixture.initial_state.rip
                            } else {
                                HexU64(fixture.initial_state.rip.get() + 4)
                            }
                        );
                        if should_fault {
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().xmm[0],
                                fixture.initial_state.sse.as_ref().unwrap().xmm[0]
                            );
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(0) }
                            );
                            let Observation::Available {
                                value: Some(exception),
                            } = &snapshot.exception
                            else {
                                panic!("missing SIMD exception")
                            };
                            assert_eq!(exception.vector, if osxmmexcpt { 19 } else { 6 });
                        } else {
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available { value: HexU64(1) }
                            );
                        }
                        checks += 1;
                    }
                }
            }
        }
        assert_eq!(checks, 1_568);

        // Twenty-four cross-lane/boundary vectors and their lane swaps span
        // every RC, old sticky history, exception-mask set and delivery map.
        let qnan = 0x7ff8_1234_5678_9abc;
        let qnan_neg = 0xfff8_1234_5678_9abc;
        let snan = 0x7ff0_1234_5678_9abc;
        let snan_neg = 0xfff0_1234_5678_9abc;
        let max = 0x7fef_ffff_ffff_ffff;
        let nextbelow_one = 0x3fefffffffffffff;
        let vectors: [(&str, [u64; 2], [u64; 2]); 24] = [
            (
                "pre_ie_suppresses_oe_pe",
                [snan, max],
                [one, 0x4000_0000_0000_0000],
            ),
            (
                "pre_de_suppresses_ue_pe",
                [1, 0x0010_0000_0000_0000],
                [one, nextbelow_one],
            ),
            (
                "masked_de_then_unmasked_pe",
                [1, 0x3ff0_0000_0000_0001],
                [one, 0x3ff0_0000_0000_0001],
            ),
            ("qnan_lane_local_de", [qnan, 1], [one, one]),
            ("snan_lane_local_de", [snan_neg, 1], [one, one]),
            ("qnan_lhs_priority", [qnan_neg, one], [qnan, one]),
            ("snan_lhs_priority", [snan_neg, one], [snan, one]),
            ("snan_rhs", [one, one], [snan_neg, one]),
            ("zero_infinity_ie", [0, one], [0x7ff0_0000_0000_0000, one]),
            ("exact_tiny", [1, one], [one, one]),
            ("inexact_tiny", [1, one], [0x3ff0_0000_0000_0001, one]),
            (
                "ue_pe_min_normal_rounding",
                [0x0010_0000_0000_0000, one],
                [nextbelow_one, one],
            ),
            ("exact_min_normal", [0x0010_0000_0000_0000, one], [one, one]),
            ("half_min_subnormal", [1, one], [0x3fe0_0000_0000_0000, one]),
            (
                "three_half_min_subnormal",
                [3, one],
                [0x3fe0_0000_0000_0000, one],
            ),
            (
                // (1 + 2^-52) × 1.5 is exactly between adjacent binary64
                // results: RC selects the lower/upper encoding as specified.
                "normal_halfway_exact_tie_rc_sensitive",
                [0x3ff0_0000_0000_0001, one],
                [0x3ff8_0000_0000_0000, one],
            ),
            (
                "normal_halfway_above",
                [0x3ff0_0000_0000_0001, one],
                [0x3ff8_0000_0000_0001, one],
            ),
            (
                "normal_halfway_below",
                [0x3ff0_0000_0000_0001, one],
                [0x3ff7_ffff_ffff_ffff, one],
            ),
            (
                "positive_overflow",
                [max, one],
                [0x4000_0000_0000_0000, one],
            ),
            (
                "negative_overflow",
                [0xffef_ffff_ffff_ffff, one],
                [0x4000_0000_0000_0000, one],
            ),
            (
                "overflow_rounding_edge",
                [max, one],
                [0x3ff0_0000_0000_0001, one],
            ),
            (
                "signed_zero",
                [0x8000_0000_0000_0000, one],
                [0x4000_0000_0000_0000, one],
            ),
            (
                "infinity_finite",
                [0xfff0_0000_0000_0000, one],
                [0x4000_0000_0000_0000, one],
            ),
            ("qnan_de_other_lane", [qnan_neg, 1], [one, one]),
        ];
        checks = 0;
        let mut normal_tie_checks = 0;
        for (name, base_lhs, base_rhs) in vectors {
            for swapped in [false, true] {
                let (lhs, rhs) = if swapped {
                    ([base_lhs[1], base_lhs[0]], [base_rhs[1], base_rhs[0]])
                } else {
                    (base_lhs, base_rhs)
                };
                let name = format!("{name}_swap{}", u8::from(swapped));
                for rc in 0u32..4 {
                    for old_sticky in 0u32..64 {
                        for mask_bits in 0u32..16 {
                            for osxmmexcpt in [false, true] {
                                let mut fixture = base.clone();
                                fixture.case_id = format!(
                                    "s2_38ap_{name}_rc{rc}_s{old_sticky:02x}_m{mask_bits}_os{}",
                                    u8::from(osxmmexcpt)
                                );
                                fixture.initial_state.sse.as_mut().unwrap().xmm[0] = lhs
                                    .into_iter()
                                    .flat_map(u64::to_le_bytes)
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect();
                                fixture.memory[1].initial_bytes_hex = rhs
                                    .into_iter()
                                    .flat_map(u64::to_le_bytes)
                                    .map(|byte| format!("{byte:02x}"))
                                    .collect();
                                let mut mxcsr = 0x0c00 | (rc << 13) | old_sticky;
                                for (index, bit) in [(0, 7), (1, 8), (2, 9), (3, 12)] {
                                    if mask_bits & (1 << index) != 0 {
                                        mxcsr |= 1 << bit;
                                    }
                                }
                                fixture.initial_state.sse.as_mut().unwrap().mxcsr =
                                    HexU64(u64::from(mxcsr));
                                fixture
                                    .mulpd_memory_rax_unmasked_controls
                                    .as_mut()
                                    .unwrap()
                                    .cr4_osxmmexcpt = osxmmexcpt;
                                let (_, ie, de, _, _, pe) =
                                    v2::independent_mulpd_for_test(lhs, rhs, mxcsr);
                                let pre =
                                    ie && mxcsr & (1 << 7) == 0 || de && mxcsr & (1 << 8) == 0;
                                let should_fault = pre || !pre && pe && mxcsr & (1 << 12) == 0;
                                fixture.expected_exit = if should_fault {
                                    v2::ExpectedExit::Exception
                                } else {
                                    v2::ExpectedExit::StopAddress
                                };
                                let loaded =
                                    Fixture::from_json(&fixture.to_json().unwrap()).unwrap();
                                let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                                let result = execute_fixture_v2(&loaded, &mut memory);
                                assert_eq!(result.backend, Backend::Interpreter);
                                result.validate_for(&loaded).unwrap_or_else(|error| panic!("{name}, RC={rc}, sticky={old_sticky:#x}, masks={mask_bits:#x}, OSXMMEXCPT={osxmmexcpt}: {error}"));
                                assert_eq!(
                                    matches!(result.outcome, Outcome::Exception {}),
                                    should_fault
                                );
                                if name.starts_with("normal_halfway_exact_tie_rc_sensitive_")
                                    && !swapped
                                    && old_sticky == 0
                                    && mask_bits == 15
                                    && osxmmexcpt
                                {
                                    let Observation::Available { value: snapshot } =
                                        &result.snapshot
                                    else {
                                        panic!("missing committed normal halfway result, RC={rc}");
                                    };
                                    let expected = match rc {
                                        0 | 2 => 0x3ff8_0000_0000_0002u64,
                                        1 | 3 => 0x3ff8_0000_0000_0001u64,
                                        _ => unreachable!(),
                                    };
                                    let expected_lane = expected
                                        .to_le_bytes()
                                        .into_iter()
                                        .map(|byte| format!("{byte:02x}"))
                                        .collect::<String>();
                                    assert!(
                                        snapshot.state.sse.as_ref().unwrap().xmm[0]
                                            .starts_with(&expected_lane),
                                        "normal halfway result for RC={rc}"
                                    );
                                    normal_tie_checks += 1;
                                }
                                checks += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(checks, 393_216);
        assert_eq!(normal_tie_checks, 4);
    }
}

#[cfg(test)]
mod cvtss2si_r32_memory_unmasked_oracle_tests {
    use super::execute_fixture_v2;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture};

    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38as_cvtss2si_r32_success_int32_min.case.json"
    );

    #[test]
    fn actual_interpreter_matches_independent_memory_oracle_over_full_control_product() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        assert_eq!(
            base.profile,
            od_testkit::v2::Profile::LongCvtss2siR32MemoryUnmaskedRaxV1
        );
        // Raw binary32 cases cover nearest range neighbors, valid -2^31 versus
        // the indefinite alias, ties and neighbors, subnormals, NaNs and infinities.
        let vectors: [(u32, [u32; 4], [bool; 4], [bool; 4]); 17] = [
            (0x4eff_ffff, [0x7fff_ff80; 4], [false; 4], [false; 4]),
            (0x4f00_0000, [0x8000_0000; 4], [true; 4], [false; 4]),
            (0xceff_ffff, [0x8000_0080; 4], [false; 4], [false; 4]),
            (0xcf00_0000, [0x8000_0000; 4], [false; 4], [false; 4]),
            (0xcf00_0001, [0x8000_0000; 4], [true; 4], [false; 4]),
            (0, [0; 4], [false; 4], [false; 4]),
            (0x8000_0000, [0; 4], [false; 4], [false; 4]),
            (0x3fc0_0000, [2, 1, 2, 1], [false; 4], [true; 4]),
            (
                0xbfc0_0000,
                [0xffff_fffe, 0xffff_fffe, 0xffff_ffff, 0xffff_ffff],
                [false; 4],
                [true; 4],
            ),
            (0x4020_0000, [2, 2, 3, 2], [false; 4], [true; 4]),
            (
                0xc020_0000,
                [0xffff_fffe, 0xffff_fffd, 0xffff_fffe, 0xffff_fffe],
                [false; 4],
                [true; 4],
            ),
            (1, [0, 0, 1, 0], [false; 4], [true; 4]),
            (0x8000_0001, [0, 0xffff_ffff, 0, 0], [false; 4], [true; 4]),
            (0x7fc0_0001, [0x8000_0000; 4], [true; 4], [false; 4]),
            (0x7f80_0001, [0x8000_0000; 4], [true; 4], [false; 4]),
            (0x7f80_0000, [0x8000_0000; 4], [true; 4], [false; 4]),
            (0xff80_0000, [0x8000_0000; 4], [true; 4], [false; 4]),
        ];
        let mut executions = 0usize;
        for (vector_index, (raw, expected, invalid, inexact)) in vectors.into_iter().enumerate() {
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    for masks in 0..4u64 {
                        for osxmmexcpt in [false, true] {
                            let mut case = base.clone();
                            case.case_id = format!(
                                "s2_38as_oracle_v{vector_index}_rc{rc}_sticky{sticky}_m{masks}_os{osxmmexcpt}"
                            );
                            case.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let im_masked = masks & 1 != 0;
                            let pm_masked = masks & 2 != 0;
                            let exception_mask_bits =
                                0x0f00 | (u64::from(im_masked) << 7) | (u64::from(pm_masked) << 12);
                            let mxcsr = exception_mask_bits | (rc << 13) | sticky;
                            case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                            case.cvtss2si_r32_memory_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let unmasked_event = (invalid[rc as usize] && !im_masked)
                                || (!invalid[rc as usize] && inexact[rc as usize] && !pm_masked);
                            case.expected_exit = if unmasked_event {
                                ExpectedExit::Exception
                            } else {
                                ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!unmasked_event))
                                },
                                "raw={raw:#010x} RC={rc} sticky={sticky:#x} masks={masks:#x} OSXMMEXCPT={osxmmexcpt}"
                            );
                            let snapshot = match &result.snapshot {
                                Observation::Available { value } => value,
                                other => panic!("missing snapshot: {other:?}"),
                            };
                            assert_eq!(
                                snapshot.state.gpr[0],
                                if unmasked_event {
                                    case.initial_state.gpr[0]
                                } else {
                                    HexU64(u64::from(expected[rc as usize]))
                                }
                            );
                            executions += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(executions, 17 * 4 * 64 * 4 * 2);

        // DM/OM/UM/ZM and FTZ are admitted and preserved, with no conversion event.
        for unrelated_masks in 0..16u64 {
            for ftz in [false, true] {
                for (raw, generated_pe) in [(0x3f80_0000u32, false), (0x3fc0_0000u32, true)] {
                    let mut case = base.clone();
                    case.case_id =
                        format!("s2_38as_unrelated_masks{unrelated_masks}_ftz{ftz}_raw{raw:08x}");
                    case.memory[1].initial_bytes_hex = raw
                        .to_le_bytes()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    let mask = (1 << 7)
                        | (1 << 12)
                        | ((unrelated_masks & 1) << 8)
                        | (((unrelated_masks >> 1) & 1) << 10)
                        | (((unrelated_masks >> 2) & 1) << 11)
                        | (((unrelated_masks >> 3) & 1) << 9);
                    let mxcsr = 0x15 | mask | (u64::from(ftz) << 15);
                    case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                    case.expected_exit = ExpectedExit::StopAddress;
                    let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                    let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                    let snapshot = match &result.snapshot {
                        Observation::Available { value } => value,
                        other => panic!("missing snapshot: {other:?}"),
                    };
                    assert_eq!(
                        snapshot.state.sse.as_ref().unwrap().mxcsr,
                        HexU64(mxcsr | (u64::from(generated_pe) << 5))
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod cvtsd2si_r32_memory_unmasked_oracle_tests {
    use super::execute_fixture_v2;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture};

    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38at_cvtsd2si_m64_i32_unmasked.case.json"
    );

    fn oracle(raw: u64, rc: u32) -> (u32, bool, bool) {
        let negative = raw >> 63 != 0;
        let exponent = ((raw >> 52) & 0x7ff) as i32;
        let fraction = raw & 0x000f_ffff_ffff_ffff;
        if exponent == 0x7ff {
            return (0x8000_0000, true, false);
        }
        let significand = if exponent == 0 {
            fraction
        } else {
            (1u64 << 52) | fraction
        };
        if significand == 0 {
            return (0, false, false);
        }
        let shift = if exponent == 0 {
            -1074
        } else {
            exponent - 1023 - 52
        };
        let (mut magnitude, discarded, divisor) = if shift >= 0 {
            if shift >= 64 || significand > (u64::MAX >> shift) {
                return (0x8000_0000, true, false);
            }
            (significand << shift, false, 1u64)
        } else {
            let bits = (-shift) as u32;
            if bits >= 64 {
                (0, true, u64::MAX)
            } else {
                let divisor = 1u64 << bits;
                (
                    significand >> bits,
                    significand & (divisor - 1) != 0,
                    divisor,
                )
            }
        };
        let remainder = if divisor == u64::MAX {
            significand
        } else {
            significand & (divisor - 1)
        };
        if discarded {
            let increment = match rc {
                0 => {
                    divisor != u64::MAX
                        && (remainder > divisor / 2
                            || remainder == divisor / 2 && magnitude & 1 != 0)
                }
                1 => negative,
                2 => !negative,
                _ => false,
            };
            if increment {
                magnitude = magnitude.saturating_add(1);
            }
        }
        let limit = if negative {
            1u64 << 31
        } else {
            (1u64 << 31) - 1
        };
        if magnitude > limit {
            return (0x8000_0000, true, false);
        }
        let bits = if negative {
            (0u64.wrapping_sub(magnitude)) as u32
        } else {
            magnitude as u32
        };
        (bits, false, discarded)
    }

    #[test]
    fn actual_interpreter_matches_independent_memory_oracle_over_full_control_product() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        assert_eq!(
            base.profile,
            od_testkit::v2::Profile::LongCvtsd2siR32MemoryUnmaskedRaxV1
        );
        let vectors = [
            0x0000_0000_0000_0000,
            0x8000_0000_0000_0000,
            0x0000_0000_0000_0001,
            0x8000_0000_0000_0001,
            0x3ff0_0000_0000_0000,
            0xbff0_0000_0000_0000,
            0x3ff7_ffff_ffff_ffff,
            0x3ff8_0000_0000_0000,
            0x3ff8_0000_0000_0001,
            0xbff7_ffff_ffff_ffff,
            0xbff8_0000_0000_0000,
            0xbff8_0000_0000_0001,
            0x4003_ffff_ffff_ffff,
            0x4004_0000_0000_0000,
            0x4004_0000_0000_0001,
            0xc003_ffff_ffff_ffff,
            0xc004_0000_0000_0000,
            0xc004_0000_0000_0001,
            0x41df_ffff_ffff_ffff,
            0x41df_ffff_ffe0_0000,
            0x41df_ffff_ffe0_0001,
            0x41e0_0000_0000_0000,
            0x41e0_0000_0000_0001,
            0xc1e0_0000_0000_0000,
            0xc1e0_0000_0000_0001,
            0xc1e0_0000_000f_ffff,
            0xc1e0_0000_0010_0000,
            0xc1e0_0000_0010_0001,
            0xc1df_ffff_ffff_ffff,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff8_0000_0000_0001,
            0xfff8_0000_0000_0001,
            0x7ff0_0000_0000_0001,
            0xfff0_0000_0000_0001,
        ];
        let mut executions = 0usize;
        for (vector_index, raw) in vectors.into_iter().enumerate() {
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    let (expected, invalid, inexact) = oracle(raw, rc as u32);
                    for masks in 0..4u64 {
                        for osxmmexcpt in [false, true] {
                            let mut case = base.clone();
                            case.case_id = format!(
                                "s2_38at_oracle_v{vector_index}_rc{rc}_sticky{sticky}_m{masks}_os{osxmmexcpt}"
                            );
                            case.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect();
                            let im_masked = masks & 1 != 0;
                            let pm_masked = masks & 2 != 0;
                            let mxcsr = 0x0f00
                                | (u64::from(im_masked) << 7)
                                | (u64::from(pm_masked) << 12)
                                | (rc << 13)
                                | sticky;
                            case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                            case.cvtsd2si_r32_memory_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let event = invalid && !im_masked || !invalid && inexact && !pm_masked;
                            case.expected_exit = if event {
                                ExpectedExit::Exception
                            } else {
                                ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!event))
                                }
                            );
                            let snapshot = match &result.snapshot {
                                Observation::Available { value } => value,
                                other => panic!("missing snapshot: {other:?}"),
                            };
                            let raised = u32::from(invalid) | (u32::from(!invalid && inexact) << 5);
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().mxcsr,
                                HexU64(mxcsr | u64::from(raised))
                            );
                            assert_eq!(
                                snapshot.state.gpr[0],
                                if event {
                                    loaded.fixture.initial_state.gpr[0]
                                } else {
                                    HexU64(u64::from(expected))
                                }
                            );
                            if event {
                                assert_eq!(snapshot.state.rip, loaded.fixture.initial_state.rip);
                                assert!(
                                    matches!(&snapshot.exception, Observation::Available { value: Some(e) } if e.vector == if osxmmexcpt { 19 } else { 6 })
                                );
                            } else {
                                assert_eq!(
                                    snapshot.state.rip,
                                    HexU64(loaded.fixture.initial_state.rip.get() + 4)
                                );
                            }
                            executions += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(executions, vectors.len() * 4 * 64 * 4 * 2);

        // Unrelated DM/OM/UM/ZM masks and FTZ may vary without conversion events.
        for unrelated_masks in 0..16u64 {
            for ftz in [false, true] {
                let mut case = base.clone();
                case.case_id = format!("s2_38at_other_masks{unrelated_masks}_ftz{ftz}");
                case.memory[1].initial_bytes_hex = 0x3ff0_0000_0000_0000u64
                    .to_le_bytes()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let unrelated = ((unrelated_masks & 1) << 8)
                    | (((unrelated_masks >> 1) & 1) << 9)
                    | (((unrelated_masks >> 2) & 1) << 10)
                    | (((unrelated_masks >> 3) & 1) << 11);
                let mxcsr = 0x1080 | unrelated | (u64::from(ftz) << 15) | 0x25;
                case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                case.expected_exit = ExpectedExit::StopAddress;
                let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                let snapshot = match &result.snapshot {
                    Observation::Available { value } => value,
                    other => panic!("missing snapshot: {other:?}"),
                };
                assert_eq!(snapshot.state.sse.as_ref().unwrap().mxcsr, HexU64(mxcsr));
            }
        }
    }
}

#[cfg(test)]
mod cvttsd2si_r32_memory_unmasked_oracle_tests {
    use super::execute_fixture_v2;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture};

    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38av_cvttsd2si_m64_i32_unmasked.case.json"
    );

    fn oracle(raw: u64) -> (u32, bool, bool) {
        let negative = raw >> 63 != 0;
        let exponent = ((raw >> 52) & 0x7ff) as i32;
        let fraction = raw & 0x000f_ffff_ffff_ffff;
        if exponent == 0x7ff {
            return (0x8000_0000, true, false);
        }
        let significand = if exponent == 0 {
            fraction
        } else {
            (1u64 << 52) | fraction
        };
        if significand == 0 {
            return (0, false, false);
        }
        let shift = if exponent == 0 {
            -1074
        } else {
            exponent - 1023 - 52
        };
        let (magnitude, discarded) = if shift >= 0 {
            if shift >= 64 || significand > (u64::MAX >> shift) {
                return (0x8000_0000, true, false);
            }
            (significand << shift, false)
        } else {
            let bits = (-shift) as u32;
            if bits >= 64 {
                (0, true)
            } else {
                let mask = (1u64 << bits) - 1;
                (significand >> bits, significand & mask != 0)
            }
        };
        let limit = if negative {
            1u64 << 31
        } else {
            (1u64 << 31) - 1
        };
        if magnitude > limit {
            return (0x8000_0000, true, false);
        }
        let result = if negative {
            (0u64.wrapping_sub(magnitude)) as u32
        } else {
            magnitude as u32
        };
        (result, false, discarded)
    }

    #[test]
    fn actual_interpreter_matches_raw_memory_oracle_over_full_control_product() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        assert_eq!(
            base.profile,
            od_testkit::v2::Profile::LongCvttsd2siR32MemoryUnmaskedRaxV1
        );
        let vectors = [
            0x0000_0000_0000_0000,
            0x8000_0000_0000_0000,
            0x0000_0000_0000_0001,
            0x8000_0000_0000_0001,
            0x3ff0_0000_0000_0000,
            0xbff0_0000_0000_0000,
            0x3ff7_ffff_ffff_ffff,
            0x3ff8_0000_0000_0000,
            0x3ff8_0000_0000_0001,
            0xbff7_ffff_ffff_ffff,
            0xbff8_0000_0000_0000,
            0xbff8_0000_0000_0001,
            0x41df_ffff_ffff_ffff,
            0x41df_ffff_fff0_0000,
            0x41df_ffff_ffe0_0000,
            0x41df_ffff_ffe0_0001,
            0x41e0_0000_0000_0000,
            0x41e0_0000_0000_0001,
            0xc1e0_0000_0000_0000,
            0xc1e0_0000_0000_0001,
            0xc1e0_0000_0017_ffff,
            0xc1e0_0000_0018_0000,
            0xc1e0_0000_0018_0001,
            0xc1e0_0000_001f_ffff,
            0xc1e0_0000_0020_0000,
            0xc1e0_0000_0020_0001,
            0xc1df_ffff_ffff_ffff,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff8_0000_0000_0001,
            0xfff8_0000_0000_0001,
            0x7ff0_0000_0000_0001,
            0xfff0_0000_0000_0001,
        ];
        let mut executions = 0usize;
        for (vector_index, raw) in vectors.into_iter().enumerate() {
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    let (expected, invalid, inexact) = oracle(raw);
                    for masks in 0..4u64 {
                        for osxmmexcpt in [false, true] {
                            let mut case = base.clone();
                            case.case_id = format!(
                                "s2_38av_oracle_v{vector_index}_rc{rc}_sticky{sticky}_m{masks}_os{osxmmexcpt}"
                            );
                            case.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|b| format!("{b:02x}"))
                                .collect();
                            let im_masked = masks & 1 != 0;
                            let pm_masked = masks & 2 != 0;
                            let mxcsr = 0x0f00
                                | (u64::from(im_masked) << 7)
                                | (u64::from(pm_masked) << 12)
                                | (rc << 13)
                                | sticky;
                            case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                            case.cvttsd2si_r32_memory_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let event = invalid && !im_masked || !invalid && inexact && !pm_masked;
                            case.expected_exit = if event {
                                ExpectedExit::Exception
                            } else {
                                ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!event))
                                }
                            );
                            let snapshot = match &result.snapshot {
                                Observation::Available { value } => value,
                                other => panic!("missing snapshot: {other:?}"),
                            };
                            let raised = u32::from(invalid) | (u32::from(!invalid && inexact) << 5);
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().mxcsr,
                                HexU64(mxcsr | u64::from(raised))
                            );
                            assert_eq!(
                                snapshot.state.gpr[0],
                                if event {
                                    loaded.fixture.initial_state.gpr[0]
                                } else {
                                    HexU64(u64::from(expected))
                                }
                            );
                            if event {
                                assert_eq!(snapshot.state.rip, loaded.fixture.initial_state.rip);
                                assert!(
                                    matches!(&snapshot.exception, Observation::Available { value: Some(e) } if e.vector == if osxmmexcpt { 19 } else { 6 })
                                );
                            } else {
                                assert_eq!(
                                    snapshot.state.rip,
                                    HexU64(loaded.fixture.initial_state.rip.get() + 4)
                                );
                            }
                            executions += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(executions, vectors.len() * 4 * 64 * 4 * 2);
        for unrelated_masks in 0..16u64 {
            for ftz in [false, true] {
                let mut case = base.clone();
                case.case_id = format!("s2_38av_other_masks{unrelated_masks}_ftz{ftz}");
                case.memory[1].initial_bytes_hex = 1.0f64
                    .to_bits()
                    .to_le_bytes()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let unrelated = ((unrelated_masks & 1) << 8)
                    | (((unrelated_masks >> 1) & 1) << 9)
                    | (((unrelated_masks >> 2) & 1) << 10)
                    | (((unrelated_masks >> 3) & 1) << 11);
                let mxcsr = 0x1080 | unrelated | (u64::from(ftz) << 15) | 0x25;
                case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                case.expected_exit = ExpectedExit::StopAddress;
                let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                let result = execute_fixture_v2(&loaded, &mut memory);
                od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                let snapshot = match &result.snapshot {
                    Observation::Available { value } => value,
                    other => panic!("missing snapshot: {other:?}"),
                };
                assert_eq!(snapshot.state.sse.as_ref().unwrap().mxcsr, HexU64(mxcsr));
            }
        }
    }
}

#[cfg(test)]
mod cvttss2si_r32_memory_unmasked_oracle_tests {
    use super::execute_fixture_v2;
    use od_testkit::HexU64;
    use od_testkit::memory::FlatMemory;
    use od_testkit::result::{Backend, Observation};
    use od_testkit::v2::{ExpectedExit, Fixture};

    const CASE: &[u8] = include_bytes!(
        "../../../tests/fixtures/x86/stage2/s2_38au_cvttss2si_m32_i32_unmasked.case.json"
    );

    fn oracle(raw: u32) -> (u32, bool, bool) {
        let negative = raw >> 31 != 0;
        let exponent = ((raw >> 23) & 0xff) as i32;
        let fraction = raw & 0x007f_ffff;
        if exponent == 0xff {
            return (0x8000_0000, true, false);
        }
        let significand = if exponent == 0 {
            fraction
        } else {
            (1u32 << 23) | fraction
        };
        if significand == 0 {
            return (0, false, false);
        }
        let shift = if exponent == 0 {
            -149
        } else {
            exponent - 127 - 23
        };
        let (magnitude, discarded) = if shift >= 0 {
            if shift >= 32 || significand > (u32::MAX >> shift) {
                return (0x8000_0000, true, false);
            }
            (significand << shift, false)
        } else {
            let bits = (-shift) as u32;
            if bits >= 32 {
                (0, true)
            } else {
                let mask = (1u32 << bits) - 1;
                (significand >> bits, significand & mask != 0)
            }
        };
        let limit = if negative {
            1u32 << 31
        } else {
            (1u32 << 31) - 1
        };
        if magnitude > limit {
            return (0x8000_0000, true, false);
        }
        let bits = if negative {
            0u32.wrapping_sub(magnitude)
        } else {
            magnitude
        };
        (bits, false, discarded)
    }

    #[test]
    fn actual_interpreter_matches_raw_u32_oracle_over_full_control_product() {
        let base = Fixture::from_json(CASE).unwrap().fixture;
        assert_eq!(
            base.profile,
            od_testkit::v2::Profile::LongCvttss2siR32MemoryUnmaskedRaxV1
        );
        assert_ne!(base.initial_state.gpr[0].get() >> 32, 0);
        let vectors: [u32; 26] = [
            0x0000_0000,
            0x8000_0000,
            0x0000_0001,
            0x8000_0001,
            0x3f80_0000,
            0xbf80_0000,
            0x3fc0_0000,
            0xbfc0_0000,
            0x4020_0000,
            0xc020_0000,
            0x0000_0002,
            0x8000_0002,
            0x7fc0_0001,
            0xffc0_0001,
            0x7f80_0001,
            0xff80_0001,
            0x7f80_0000,
            0xff80_0000,
            0x4eff_ffff,
            0x4f00_0000,
            0x4f00_0001,
            0xceff_ffff,
            0xcf00_0000,
            0xcf00_0001,
            0x4e7f_ffff,
            0xce7f_ffff,
        ];
        let mut executions = 0usize;
        for (vector_index, raw) in vectors.into_iter().enumerate() {
            let (expected, invalid, inexact) = oracle(raw);
            for rc in 0..4u64 {
                for sticky in 0..64u64 {
                    for masks in 0..4u64 {
                        for osxmmexcpt in [false, true] {
                            let mut case = base.clone();
                            case.case_id = format!(
                                "s2_38au_oracle_v{vector_index}_rc{rc}_sticky{sticky}_m{masks}_os{osxmmexcpt}"
                            );
                            case.memory[1].initial_bytes_hex = raw
                                .to_le_bytes()
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            let im_masked = masks & 1 != 0;
                            let pm_masked = masks & 2 != 0;
                            let mxcsr = 0x0f00
                                | (u64::from(im_masked) << 7)
                                | (u64::from(pm_masked) << 12)
                                | (rc << 13)
                                | sticky;
                            case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                            case.cvttss2si_r32_memory_unmasked_controls
                                .as_mut()
                                .unwrap()
                                .cr4_osxmmexcpt = osxmmexcpt;
                            let event =
                                (invalid && !im_masked) || (!invalid && inexact && !pm_masked);
                            case.expected_exit = if event {
                                ExpectedExit::Exception
                            } else {
                                ExpectedExit::StopAddress
                            };
                            let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                            let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                            let result = execute_fixture_v2(&loaded, &mut memory);
                            assert_eq!(result.backend, Backend::Interpreter);
                            od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                            assert_eq!(
                                result.instructions_executed,
                                Observation::Available {
                                    value: HexU64(u64::from(!event))
                                },
                                "raw={raw:#010x} RC={rc} sticky={sticky:#x} masks={masks:#x} OSXMMEXCPT={osxmmexcpt}"
                            );
                            let snapshot = match &result.snapshot {
                                Observation::Available { value } => value,
                                other => panic!("missing snapshot: {other:?}"),
                            };
                            let raised = u64::from(invalid) | (u64::from(!invalid && inexact) << 5);
                            assert_eq!(
                                snapshot.state.sse.as_ref().unwrap().mxcsr,
                                HexU64(mxcsr | raised)
                            );
                            assert_eq!(
                                snapshot.state.gpr[0],
                                if event {
                                    case.initial_state.gpr[0]
                                } else {
                                    HexU64(u64::from(expected))
                                }
                            );
                            if event {
                                assert_eq!(snapshot.state.rip, case.initial_state.rip);
                                assert!(
                                    matches!(&snapshot.exception, Observation::Available { value: Some(e) } if e.vector == if osxmmexcpt { 19 } else { 6 })
                                );
                            } else {
                                assert_eq!(
                                    snapshot.state.rip,
                                    HexU64(case.initial_state.rip.get() + 4)
                                );
                            }
                            executions += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(executions, vectors.len() * 4 * 64 * 4 * 2);

        for unrelated_masks in 0..16u64 {
            for ftz in [false, true] {
                for (raw, generated_pe) in [(0x3f80_0000u32, false), (0x3fc0_0000u32, true)] {
                    let mut case = base.clone();
                    case.case_id =
                        format!("s2_38au_unrelated_masks{unrelated_masks}_ftz{ftz}_raw{raw:08x}");
                    case.memory[1].initial_bytes_hex = raw
                        .to_le_bytes()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    let mask = (1 << 7)
                        | (1 << 12)
                        | ((unrelated_masks & 1) << 8)
                        | (((unrelated_masks >> 1) & 1) << 10)
                        | (((unrelated_masks >> 2) & 1) << 11)
                        | (((unrelated_masks >> 3) & 1) << 9);
                    let mxcsr = 0x15 | mask | (u64::from(ftz) << 15);
                    case.initial_state.sse.as_mut().unwrap().mxcsr = HexU64(mxcsr);
                    let loaded = Fixture::from_json(&case.to_json().unwrap()).unwrap();
                    let mut memory = FlatMemory::from_fixture(&loaded.fixture).unwrap();
                    let result = execute_fixture_v2(&loaded, &mut memory);
                    od_testkit::v2::compare(&loaded, &result, &result).unwrap();
                    let snapshot = match &result.snapshot {
                        Observation::Available { value } => value,
                        other => panic!("missing snapshot: {other:?}"),
                    };
                    assert_eq!(
                        snapshot.state.sse.as_ref().unwrap().mxcsr,
                        HexU64(mxcsr | (u64::from(generated_pe) << 5))
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod cvtdq2ps_m128_unmasked_profile_tests {
    use super::*;

    fn load(bytes: &[u8]) -> od_testkit::v2::LoadedFixture {
        od_testkit::v2::Fixture::from_json(bytes).expect("S2-38ba fixture schema")
    }

    #[test]
    fn literal_fixtures_execute_and_validate() {
        let fixtures: [&[u8]; 16] = [
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_nearest_tie_down_masked_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_nearest_tie_up_masked_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_directed_down_masked_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_directed_up_masked_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_toward_zero_masked_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane0_only_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane1_only_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane2_only_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane3_only_xm.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_unmasked_pe_simd_ud.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_stale_pe_exact_success.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_absent_sse2_ud.case.json"
            ),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_em_osfxsr_ud.case.json"
            ),
            include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_ts_nm.case.json"),
            include_bytes!(
                "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_aligned_ac1_success.case.json"
            ),
        ];
        for bytes in fixtures {
            let loaded = load(bytes);
            let mut memory = od_testkit::memory::FlatMemory::from_fixture(&loaded.fixture).unwrap();
            let result = execute_fixture_v2(&loaded, &mut memory);
            result
                .validate_for(&loaded)
                .unwrap_or_else(|error| panic!("{}: {error:?}", loaded.fixture.case_id));
        }
    }

    #[test]
    fn schema_and_result_tampering_fail_closed() {
        let success = load(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json"
        ));
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&success.fixture).unwrap();
        let result = execute_fixture_v2(&success, &mut memory);
        result.validate_for(&success).unwrap();
        let mut tampered = result.clone();
        let snapshot = match &mut tampered.snapshot {
            Observation::Available { value } => value,
            _ => panic!("expected interpreter snapshot"),
        };
        snapshot.state.sse.as_mut().unwrap().xmm[0] = "00".repeat(16);
        assert!(
            tampered.validate_for(&success).is_err(),
            "destination tampering"
        );
        let mut tampered = result.clone();
        let snapshot = match &mut tampered.snapshot {
            Observation::Available { value } => value,
            _ => unreachable!(),
        };
        snapshot.state.sse.as_mut().unwrap().mxcsr = HexU64(0);
        assert!(tampered.validate_for(&success).is_err(), "MXCSR tampering");
        let mut tampered = result.clone();
        let snapshot = match &mut tampered.snapshot {
            Observation::Available { value } => value,
            _ => unreachable!(),
        };
        snapshot.memory[1].bytes_hex.replace_range(..2, "ff");
        assert!(
            tampered.validate_for(&success).is_err(),
            "source memory tampering"
        );
        let mut tampered = result.clone();
        tampered.instructions_executed = Observation::Available { value: HexU64(0) };
        assert!(
            tampered.validate_for(&success).is_err(),
            "retirement tampering"
        );
        let mut tampered = result.clone();
        let snapshot = match &mut tampered.snapshot {
            Observation::Available { value } => value,
            _ => unreachable!(),
        };
        snapshot
            .cvtdq2ps_m128_unmasked_controls
            .as_mut()
            .unwrap()
            .sse2_available = false;
        assert!(
            tampered.validate_for(&success).is_err(),
            "controls echo tampering"
        );
        let event = load(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane0_only_xm.case.json"
        ));
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(&event.fixture).unwrap();
        let result = execute_fixture_v2(&event, &mut memory);
        let mut tampered = result.clone();
        let snapshot = match &mut tampered.snapshot {
            Observation::Available { value } => value,
            _ => unreachable!(),
        };
        let Observation::Available {
            value: Some(exception),
        } = &mut snapshot.exception
        else {
            panic!("expected exception metadata")
        };
        exception.vector = 6;
        assert!(
            tampered.validate_for(&event).is_err(),
            "exception vector tampering"
        );
        let mut input: serde_json::Value = serde_json::from_slice(include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json")).unwrap();
        input
            .as_object_mut()
            .unwrap()
            .remove("cvtdq2ps_m128_unmasked_controls");
        assert!(
            od_testkit::v2::Fixture::from_json(&serde_json::to_vec(&input).unwrap()).is_err(),
            "missing controls"
        );
        let mut input: serde_json::Value = serde_json::from_slice(include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json")).unwrap();
        input["expected_exit"] = serde_json::json!("exception");
        assert!(
            od_testkit::v2::Fixture::from_json(&serde_json::to_vec(&input).unwrap()).is_err(),
            "exact success with exception exit"
        );
        let mut input: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_lane0_only_xm.case.json"
        ))
        .unwrap();
        input["expected_exit"] = serde_json::json!("stop_address");
        assert!(
            od_testkit::v2::Fixture::from_json(&serde_json::to_vec(&input).unwrap()).is_err(),
            "unmasked PE with stop exit"
        );
        let mut input: serde_json::Value = serde_json::from_slice(include_bytes!("../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json")).unwrap();
        input["memory"][1]["permissions"]["write"] = serde_json::json!(true);
        assert!(
            od_testkit::v2::Fixture::from_json(&serde_json::to_vec(&input).unwrap()).is_err(),
            "writable RHS"
        );
    }

    #[test]
    fn jit_and_native_fixture_routes_are_denied() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_38ba_cvtdq2ps_exact_signed_endpoints_success.case.json"
        );
        let unsupported = ExitCode::from(super::EXIT_UNSUPPORTED);
        for backend in [
            od_testkit::result::Backend::Jit,
            od_testkit::result::Backend::NativeX86,
        ] {
            let status = super::run_fixture_v2(bytes, backend);
            assert_eq!(format!("{status:?}"), format!("{unsupported:?}"));
        }
    }
}

#[cfg(test)]
mod rep_fault_reducer_evidence_tests {
    #[test]
    fn unchanged_reduced_fixture_retains_noncanonical_original_bytes_and_digest() {
        let bytes = include_bytes!(
            "../../../tests/fixtures/x86/stage2/s2_42l_rep_stosb_canonical48_gp.case.json"
        );
        let loaded = crate::test_cli::v2::Fixture::from_json(bytes).unwrap();
        let mut noncanonical = b" \n".to_vec();
        noncanonical.extend_from_slice(bytes);
        let reparsed = crate::test_cli::v2::Fixture::from_json(&noncanonical).unwrap();
        assert_eq!(reparsed.fixture, loaded.fixture);
        let unchanged = super::rep_fault_reduced_fixture_bytes(
            &loaded.fixture,
            &reparsed.fixture,
            &noncanonical,
        )
        .unwrap();
        assert_eq!(unchanged, noncanonical);
        assert_eq!(od_testkit::sha256_hex(&unchanged), reparsed.input_sha256);

        let mut changed = loaded.fixture.clone();
        changed.initial_state.gpr[0] = od_testkit::HexU64(0x1122_3344_5566_7700);
        let changed_bytes =
            super::rep_fault_reduced_fixture_bytes(&loaded.fixture, &changed, &noncanonical)
                .unwrap();
        assert_ne!(
            od_testkit::sha256_hex(&changed_bytes),
            reparsed.input_sha256
        );
        assert_eq!(
            crate::test_cli::v2::Fixture::from_json(&changed_bytes)
                .unwrap()
                .fixture,
            changed
        );
    }
}

#[cfg(test)]
mod sqrtss_fault_reducer_tests {
    use super::*;

    const FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/x86/stage2/s2_42o_sqrtss_snan_fault.case.json");

    fn loaded() -> v2::LoadedFixture {
        v2::Fixture::from_json(FIXTURE).unwrap()
    }

    fn run_raw(fixture: &v2::Fixture, digest: &str) -> v2::RunResult {
        let loaded = v2::LoadedFixture {
            fixture: fixture.clone(),
            input_sha256: digest.into(),
        };
        let mut memory = od_testkit::memory::FlatMemory::from_fixture(fixture).unwrap();
        execute_fixture_v2(&loaded, &mut memory)
    }

    fn fault(result: &mut v2::RunResult) -> &mut od_testkit::v2::Snapshot {
        match &mut result.snapshot {
            Observation::Available { value } => value,
            Observation::Unavailable { .. } => panic!("missing snapshot"),
        }
    }

    fn sse_snan_with_payload(payload: u32) -> v2::Fixture {
        let mut fixture = loaded().fixture;
        let sse = fixture.initial_state.sse.as_mut().unwrap();
        let mut bytes = (0..16)
            .map(|i| u8::from_str_radix(&sse.xmm[1][i * 2..i * 2 + 2], 16).unwrap())
            .collect::<Vec<_>>();
        bytes[..4].copy_from_slice(&(0x7f80_0000 | payload).to_le_bytes());
        sse.xmm[1] = bytes.iter().map(|b| format!("{b:02x}")).collect();
        fixture
    }

    #[test]
    fn stable_ie_omission_is_reduced_and_strict_validator_still_rejects_it() {
        let fixture = sse_snan_with_payload(0x200005);
        let digest = od_testkit::sha256_hex(&fixture.to_json().unwrap());
        let baseline = run_raw(&fixture, &digest);
        baseline
            .validate_for(&v2::LoadedFixture {
                fixture: fixture.clone(),
                input_sha256: digest.clone(),
            })
            .unwrap();
        let mut omitted = baseline.clone();
        fault(&mut omitted).state.sse.as_mut().unwrap().mxcsr.0 &= !1;
        omitted.validate().unwrap();
        assert!(
            omitted
                .validate_for(&v2::LoadedFixture {
                    fixture: fixture.clone(),
                    input_sha256: digest.clone()
                })
                .is_err()
        );
        let reduction = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            48,
            |candidate| {
                let candidate_digest = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &candidate_digest);
                fault(&mut result).state.sse.as_mut().unwrap().mxcsr.0 &= !1;
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(
            reduction.stop,
            SqrtssFaultReductionStop::Reduced,
            "{:?}",
            reduction.stop_detail
        );
        assert_eq!(reduction.final_payload, Some(1));
        assert_eq!(
            reduction.initial_fingerprint.unwrap().differing_bits,
            ["mxcsr.ie"]
        );
        assert_eq!(reduction.actual_callbacks, 8);
    }

    #[test]
    fn stable_destination_corruption_has_exact_bit_fingerprint() {
        let fixture = sse_snan_with_payload(0x200001);
        let digest = od_testkit::sha256_hex(&fixture.to_json().unwrap());
        let reduction = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            48,
            |candidate| {
                let candidate_digest = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &candidate_digest);
                let state = &mut fault(&mut result).state;
                let sse = state.sse.as_mut().unwrap();
                let mut bytes = (0..16)
                    .map(|i| u8::from_str_radix(&sse.xmm[0][i * 2..i * 2 + 2], 16).unwrap())
                    .collect::<Vec<_>>();
                bytes[0] ^= 1 << 5;
                sse.xmm[0] = bytes.iter().map(|b| format!("{b:02x}")).collect();
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(
            reduction.stop,
            SqrtssFaultReductionStop::Reduced,
            "{:?}",
            reduction.stop_detail
        );
        assert_eq!(reduction.final_payload, Some(1));
        assert_eq!(
            reduction.initial_fingerprint.unwrap().differing_bits,
            ["xmm0.low32.bit5"]
        );
    }

    #[test]
    fn raw_evidence_serialization_keeps_malformed_results_available_for_failure_reports() {
        let loaded = loaded();
        let mut result = run_raw(&loaded.fixture, &loaded.input_sha256);
        result.schema_version = 99;
        assert!(result.validate().is_err());
        let bytes = super::serialize_v2_result_raw(&result).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved["schema_version"], 99);
        assert_eq!(
            od_testkit::sha256_hex(&bytes),
            od_testkit::sha256_hex(&super::serialize_v2_result_raw(&result).unwrap())
        );
    }

    #[test]
    fn wrong_fault_flaky_and_callback_budget_fail_closed() {
        let fixture = sse_snan_with_payload(0x200001);
        let digest = od_testkit::sha256_hex(&fixture.to_json().unwrap());
        let wrong = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            48,
            |candidate| {
                let cd = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &cd);
                fault(&mut result).exception = Observation::Available {
                    value: Some(od_testkit::result::ExceptionSnapshot {
                        vector: 6,
                        error_code: Observation::Unavailable {
                            reason: "not applicable".into(),
                        },
                        faulting_rip: candidate.initial_state.rip,
                        fault_address: Observation::Unavailable {
                            reason: "no address".into(),
                        },
                    }),
                };
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(wrong.stop, SqrtssFaultReductionStop::CallbackError);
        let mut calls = 0;
        let flaky = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            48,
            |candidate| {
                calls += 1;
                let cd = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &cd);
                if calls == 2 {
                    fault(&mut result).state.sse.as_mut().unwrap().mxcsr.0 &= !1;
                }
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(flaky.stop, SqrtssFaultReductionStop::FlakyInitial);
        let bounded = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            4,
            |candidate| {
                let cd = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &cd);
                fault(&mut result).state.sse.as_mut().unwrap().mxcsr.0 &= !1;
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(
            bounded.stop,
            SqrtssFaultReductionStop::CallbackBudgetExhausted
        );
        assert_eq!(bounded.actual_callbacks, 4);

        let high96 = od_testkit::sqrtss_fault_reducer::reduce_sqrtss_fault_fixture(
            &fixture,
            &digest,
            48,
            |candidate| {
                let cd = if candidate == &fixture {
                    digest.clone()
                } else {
                    od_testkit::sha256_hex(&candidate.to_json().unwrap())
                };
                let mut result = run_raw(candidate, &cd);
                let sse = fault(&mut result).state.sse.as_mut().unwrap();
                sse.mxcsr.0 &= !1;
                let mut bytes = (0..16)
                    .map(|i| u8::from_str_radix(&sse.xmm[0][i * 2..i * 2 + 2], 16).unwrap())
                    .collect::<Vec<_>>();
                bytes[7] ^= 1;
                sse.xmm[0] = bytes.iter().map(|b| format!("{b:02x}")).collect();
                Ok(result)
            },
        )
        .unwrap();
        assert_eq!(high96.stop, SqrtssFaultReductionStop::CallbackError);
        assert!(
            high96
                .stop_detail
                .unwrap()
                .contains("architectural state outside")
        );
    }
}
