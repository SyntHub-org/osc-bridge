//! ScriptEngine behaviour tests — sandbox, helpers, timeout, memory cap.

use osc_bridge::routing::DynamicRoutes;
use osc_bridge::scripting::{Profile, ScriptContext, ScriptEngine};
use serde_json::{json, Value};
use std::time::Instant;

#[test]
fn transform_linear_scaling() {
    let e = ScriptEngine::new().unwrap();
    let v = e.eval_transform("return math.floor(value * 127 / 1000)", 500).unwrap();
    assert_eq!(v, 63);
}

#[test]
fn transform_exp_curve() {
    let e = ScriptEngine::new().unwrap();
    // Map 0..127 through an exp curve. Just verify it runs and produces a sensible value.
    let v = e.eval_transform("local e = math.exp(1); return math.floor(127 * (math.exp(value / 127) - 1) / (e - 1))", 64).unwrap();
    assert!((0..=127).contains(&v), "got {v}");
}

#[test]
fn transform_uses_ob_clamp() {
    let e = ScriptEngine::new().unwrap();
    let v = e.eval_transform("return ob.u7_clamp(value * 2)", 200).unwrap();
    assert_eq!(v, 127);
    let v = e.eval_transform("return ob.u7_clamp(value * 2)", -5).unwrap();
    assert_eq!(v, 0);
}

#[test]
fn ob_u14_split() {
    let e = ScriptEngine::new().unwrap();
    // 12345 = 0x3039 → msb 0x60, lsb 0x39
    let msb = e.eval_transform("return ob.u14_msb(value)", 12345).unwrap();
    let lsb = e.eval_transform("return ob.u14_lsb(value)", 12345).unwrap();
    assert_eq!(msb, 0x60);
    assert_eq!(lsb, 0x39);
}

#[test]
fn script_xor_checksum_on_payload() {
    let e = ScriptEngine::new().unwrap();
    let ctx = ScriptContext {
        payload: vec![0x12, 0x34, 0x56],
        direction: "osc_to_midi".into(),
        command: "cmd".into(),
        ..Default::default()
    };
    let out = e.run_script(
        "ctx = ...; ctx.checksum = ob.checksum_xor(ctx.payload); return ctx",
        ctx,
    ).unwrap().unwrap();
    // 0x12 ^ 0x34 ^ 0x56 = 0x70, & 0x7F = 0x70
    assert_eq!(out.checksum, Some(0x70));
}

#[test]
fn sandbox_blocks_os_execute() {
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform("os.execute('echo pwned'); return 0", 0);
    assert!(err.is_err(), "os.execute should be unreachable");
}

#[test]
fn sandbox_blocks_io_open() {
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform("io.open('/etc/passwd'); return 0", 0);
    assert!(err.is_err(), "io.open should be unreachable");
}

#[test]
fn sandbox_blocks_require() {
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform("require('os'); return 0", 0);
    assert!(err.is_err(), "require should be unreachable");
}

#[test]
fn infinite_loop_timeouts_cleanly() {
    let e = ScriptEngine::new().unwrap();
    let start = Instant::now();
    let err = e.eval_transform("while true do end\nreturn 0", 0);
    let elapsed = start.elapsed();
    assert!(err.is_err(), "expected timeout error");
    assert!(elapsed.as_millis() < 500, "took {}ms (should be <500)", elapsed.as_millis());
    let msg = format!("{}", err.unwrap_err());
    assert!(msg.contains("Timeout") || msg.contains("timeout"),
        "expected timeout in error msg, got: {msg}");
}

#[test]
fn memory_cap_enforced() {
    let e = ScriptEngine::new().unwrap();
    // A 1.2 MB string in a few instructions blows past 1 MiB: memory error.
    let err = e.eval_transform("local s = string.rep('x', 1200000); return #s", 0)
        .expect_err("huge allocation should fail");
    let msg = format!("{err:#}").to_lowercase();
    assert!(msg.contains("memory") && !msg.contains("timeout"), "got: {msg}");
}

#[test]
fn script_can_drop_message_with_nil() {
    let e = ScriptEngine::new().unwrap();
    let ctx = ScriptContext {
        args: vec![0],
        direction: "midi_to_osc".into(),
        ..Default::default()
    };
    let out = e.run_script("ctx = ...; if ctx.args[1] == 0 then return nil end; return ctx", ctx).unwrap();
    assert!(out.is_none(), "script returning nil should drop the message");
}

#[test]
fn script_mutates_args() {
    let e = ScriptEngine::new().unwrap();
    let ctx = ScriptContext { args: vec![10, 20], ..Default::default() };
    let out = e.run_script("ctx = ...; ctx.args[1] = ctx.args[1] + ctx.args[2]; return ctx", ctx).unwrap().unwrap();
    assert_eq!(out.args, vec![30, 20]);
}

// --- Phase 1 (Electra One groundwork) ---------------------------------------

#[test]
fn device_state_persists_across_calls() {
    let e = ScriptEngine::new().unwrap();
    // Write state in one call.
    let _ = e.eval_transform("ob.state.counter = (ob.state.counter or 0) + value; return 0", 5).unwrap();
    let _ = e.eval_transform("ob.state.counter = (ob.state.counter or 0) + value; return 0", 7).unwrap();
    // Read it back.
    let v = e.eval_transform("return ob.state.counter", 0).unwrap();
    assert_eq!(v, 12);
}

#[test]
fn device_state_isolated_per_engine() {
    let a = ScriptEngine::new().unwrap();
    let b = ScriptEngine::new().unwrap();
    let _ = a.eval_transform("ob.state.x = 42; return 0", 0).unwrap();
    let v = b.eval_transform("return ob.state.x or -1", 0).unwrap();
    assert_eq!(v, -1, "engines must not share state");
}

#[test]
fn json_decode_roundtrip() {
    let e = ScriptEngine::new().unwrap();
    // Decode an object, then re-encode, compare by re-decoding (field order
    // is not guaranteed in encode output).
    let ctx = ScriptContext {
        args: vec![],
        direction: "test".into(),
        ..Default::default()
    };
    let out = e.run_script(
        r#"
        local t = ob.json_decode('{"name":"Filter","cc":74,"vals":[0,64,127]}')
        assert(t.name == "Filter", "name mismatch")
        assert(t.cc == 74, "cc mismatch")
        assert(#t.vals == 3 and t.vals[2] == 64, "array mismatch")
        local s = ob.json_encode(t)
        local t2 = ob.json_decode(s)
        assert(t2.name == "Filter" and t2.cc == 74, "roundtrip failed")
        return nil
        "#,
        ctx,
    ).unwrap();
    assert!(out.is_none());
}

#[test]
fn json_decode_malformed_errors() {
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform("ob.json_decode('{not json'); return 0", 0);
    assert!(err.is_err(), "malformed JSON should error");
}

#[test]
fn json_decode_large_payload_under_preset_profile() {
    // Build a JSON payload representative of a small Electra preset (~80 KB
    // of values). Default profile's 1 MiB cap and 10 ms budget would be
    // tight; PresetIngest has 4 MiB / 500 ms.
    let mut items = String::from("[");
    for i in 0..2000 {
        if i > 0 { items.push(','); }
        items.push_str(&format!(r#"{{"id":{i},"name":"ctrl_{i}","cc":{}}}"#, i % 128));
    }
    items.push(']');
    let e = ScriptEngine::new().unwrap();
    let code = format!(
        "local t = ob.json_decode([==[{items}]==]); return #t"
    );
    let v = e.eval_transform_with(Profile::PresetIngest, &code, 0).unwrap();
    assert_eq!(v, 2000);
}

#[test]
fn preset_ingest_profile_widens_instruction_budget() {
    // Sized by instruction count, not by time: a numeric `for` loop costs
    // about 2 Lua VM instructions per iteration, so 200_000 iterations are
    // ~400k instructions. That must exceed the Default profile's instruction
    // budget (< 400k) and fit the PresetIngest budget (> 400k, with margin).
    // Separate engines: the verdict of one run cannot depend on the other.
    let busy = "local x=0; for i=1,200000 do x=x+i end; return x % 127";
    let default_engine = ScriptEngine::new().unwrap();
    let err = default_engine.eval_transform_with(Profile::Default, busy, 0)
        .expect_err("Default instruction budget must be exceeded");
    assert!(format!("{err:#}").contains("Timeout"), "got: {err:#}");
    let ingest_engine = ScriptEngine::new().unwrap();
    let v = ingest_engine.eval_transform_with(Profile::PresetIngest, busy, 0).unwrap();
    assert!((0..127).contains(&v));
}

#[test]
fn run_is_not_stopped_by_the_deadline_of_a_previous_run_of_the_same_engine() {
    // A single native call (no VM instruction while it runs) that lasts well
    // over the Default 10 ms deadline (quadratic pattern match: ~85 ms here,
    // far under the 500 ms deadline of the profile even on a machine several
    // times slower), then a short loop so the instruction hook fires after it.
    // Instruction count stays far under 20M. The Lua sandbox has no clock.
    let slow = "local s = string.rep('a', 5000); local _ = s:find('.-b'); \
                local x=0; for i=1,100000 do x=x+i end; return x % 127";
    let e = ScriptEngine::new().unwrap();
    assert_eq!(e.eval_transform_with(Profile::Default, "return 7", 0).unwrap(), 7);
    let start = Instant::now();
    let v = e.eval_transform_with(Profile::PresetIngest, slow, 0)
        .expect("a run must not suffer the deadline of the run before it");
    assert!(start.elapsed().as_millis() > 10, "script too fast to prove anything");
    assert!((0..127).contains(&v));
}

#[test]
fn run_longer_than_its_own_deadline_under_the_instruction_budget_times_out() {
    // The native call outlasts the 10 ms Default deadline of its own run;
    // the following loop gives the hook a chance to see the deadline.
    let slow = "local s = string.rep('a', 12000); local _ = s:find('.-b'); \
                local x=0; for i=1,20000 do x=x+i end; return x % 127";
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform_with(Profile::Default, slow, 0)
        .expect_err("a run past its own deadline must be stopped");
    assert!(format!("{err:#}").contains("Timeout"), "got: {err:#}");
}

#[test]
fn small_script_fits_default_instruction_budget() {
    let e = ScriptEngine::new().unwrap();
    let v = e.eval_transform_with(
        Profile::Default,
        "local x=0; for i=1,100 do x=x+i end; return x % 127",
        0,
    ).unwrap();
    assert!((0..127).contains(&v));
}

#[test]
fn infinite_loop_stops_with_timeout_error_under_every_profile() {
    let e = ScriptEngine::new().unwrap();
    for profile in [Profile::Default, Profile::PresetIngest] {
        let err = e.eval_transform_with(profile, "while true do end\nreturn 0", 0)
            .expect_err("an endless loop must be stopped");
        assert!(format!("{err:#}").contains("Timeout"), "{profile:?}: {err:#}");
    }
}

#[test]
fn preset_ingest_keeps_its_wider_memory_cap_and_default_keeps_its_own() {
    let e = ScriptEngine::new().unwrap();
    // One 1.2 MB string in a handful of instructions: over Default's 1 MiB,
    // under PresetIngest's 4 MiB (string.rep's buffer included), far under
    // both instruction budgets. 1_200_000 % 127 == 104.
    let alloc = "local s = string.rep('x', 1200000); return #s % 127";
    let assert_memory_error = |e: &ScriptEngine| {
        let err = e.eval_transform_with(Profile::Default, alloc, 0)
            .expect_err("Default memory cap must refuse 2 MiB");
        let msg = format!("{err:#}").to_lowercase();
        assert!(msg.contains("memory"), "expected memory error, got: {msg}");
        assert!(!msg.contains("timeout"), "stopped by budget, not memory: {msg}");
    };
    assert_memory_error(&e);
    assert_eq!(e.eval_transform_with(Profile::PresetIngest, alloc, 0).unwrap(), 104);
    assert_memory_error(&e);
}

#[test]
fn memory_cap_restored_after_preset_profile() {
    let e = ScriptEngine::new().unwrap();
    // Run a preset-ingest call that allocates a large string (under 4 MiB).
    let big = "local s = string.rep('x', 1200000); return #s % 127";
    let _ = e.eval_transform_with(Profile::PresetIngest, big, 0).unwrap();
    // After it returns, Default cap must be back in effect: the same
    // allocation must fail with a memory error.
    let err = e.eval_transform(big, 0).expect_err("Default memory cap must be restored");
    let msg = format!("{err:#}").to_lowercase();
    assert!(msg.contains("memory") && !msg.contains("timeout"), "got: {msg}");
}

#[test]
fn log_warn_and_error_are_callable() {
    let e = ScriptEngine::new().unwrap();
    // Just verify they exist and don't crash; stderr output is not captured.
    let v = e.eval_transform("ob.log_warn('hi'); ob.log_error('oops'); return 1", 0).unwrap();
    assert_eq!(v, 1);
}

// --- Phase 2 (dynamic routing via Lua) -------------------------------------

#[test]
fn register_cc_route_from_lua_updates_shared_handle() {
    let routes = DynamicRoutes::handle();
    let e = ScriptEngine::new_with_routes(routes.clone()).unwrap();
    let _ = e.eval_transform_with(
        Profile::PresetIngest,
        r#"
        ob.register_cc_route(nil, 0, 74, "/electra1/p1/cutoff", 0, 127)
        ob.register_cc_route(1,   0, 10, "/electra1/p1/mix",    -64, 63)
        return 0
        "#,
        0,
    ).unwrap();
    let g = routes.lock().unwrap();
    assert_eq!(g.by_cc.len(), 2);
    assert_eq!(g.lookup_osc("/electra1/p1/cutoff").unwrap().cc, 74);
    assert_eq!(g.lookup_osc("/electra1/p1/mix").unwrap().max, 63);
}

#[test]
fn set_and_get_current_page_from_lua() {
    let routes = DynamicRoutes::handle();
    let e = ScriptEngine::new_with_routes(routes.clone()).unwrap();
    let v = e.eval_transform(
        "ob.set_current_page(3); return ob.get_current_page()",
        0,
    ).unwrap();
    assert_eq!(v, 3);
    assert_eq!(routes.lock().unwrap().current_page, Some(3));
    // nil clears
    let _ = e.eval_transform("ob.set_current_page(nil); return 0", 0).unwrap();
    assert_eq!(routes.lock().unwrap().current_page, None);
}

#[test]
fn clear_routes_from_lua() {
    let routes = DynamicRoutes::handle();
    let e = ScriptEngine::new_with_routes(routes.clone()).unwrap();
    let _ = e.eval_transform(
        r#"ob.register_cc_route(nil, 0, 1, "/x", 0, 127); ob.clear_routes(); return 0"#,
        0,
    ).unwrap();
    assert!(routes.lock().unwrap().by_cc.is_empty());
}

#[test]
fn emit_sysex_queues_blocks_across_one_call() {
    let e = ScriptEngine::new().unwrap();
    let _ = e.eval_transform(r#"
        ob.emit_sysex({0x02, 0x01}, true)
        ob.emit_sysex({0xF0, 0x00, 0x21, 0x45, 0x20, 0x08, 0x00, 0x00, 0xF7}, false)
        return 0
    "#, 0).unwrap();
    let blocks = e.drain_emits();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].bytes, vec![0x02, 0x01]);
    assert!(blocks[0].wrap);
    assert_eq!(blocks[1].bytes.first(), Some(&0xF0));
    assert!(!blocks[1].wrap);
}

#[test]
fn drain_emits_empties_queue() {
    let e = ScriptEngine::new().unwrap();
    let _ = e.eval_transform("ob.emit_sysex({1,2,3}); return 0", 0).unwrap();
    assert_eq!(e.drain_emits().len(), 1);
    assert_eq!(e.drain_emits().len(), 0, "second drain must be empty");
}

#[test]
fn emit_sysex_default_wrap_is_true() {
    let e = ScriptEngine::new().unwrap();
    let _ = e.eval_transform("ob.emit_sysex({9,9,9}); return 0", 0).unwrap();
    assert!(e.drain_emits()[0].wrap, "default wrap must be true");
}

#[test]
fn routing_fns_error_on_engine_without_handle() {
    let e = ScriptEngine::new().unwrap();
    let err = e.eval_transform(
        r#"ob.register_cc_route(nil, 0, 1, "/x", 0, 127); return 0"#,
        0,
    );
    assert!(err.is_err(), "must fail loudly when no routes handle is attached");
    let msg = format!("{:#}", err.unwrap_err());
    assert!(msg.contains("new_with_routes"), "error should hint at the fix, got: {msg}");
}

// ---- what a script returns ------------------------------------------------------------------

fn returned(e: &ScriptEngine, code: &str) -> anyhow::Result<Value> {
    e.call_json(code, &json!({}))
}

fn still_runs(e: &ScriptEngine) {
    assert_eq!(e.eval_transform("return value + 1", 1).unwrap(), 2, "the engine runs the next script");
}

/// A table of ${levels} tables, one inside the other.
fn nested(levels: usize) -> String {
    format!("local t = {{1}} for i = 2, {levels} do t = {{t}} end ")
}

const CYCLES: [&str; 4] = [
    "local t = {} t.me = t ",
    "local t = {} t[1] = t ",
    "local t, u = {}, {} t.u = u u.t = t ",
    "local t = {1, 2} t[3] = {deep = {t}} ",
];

#[test]
fn a_script_returning_a_cyclic_table_is_a_script_error() {
    for cycle in CYCLES {
        let e = ScriptEngine::new().unwrap();
        assert!(returned(&e, &format!("{cycle}return t")).is_err(), "{cycle}");
        still_runs(&e);
    }
}

#[test]
fn a_script_returning_a_table_deeper_than_the_limit_is_a_script_error() {
    let e = ScriptEngine::new().unwrap();
    assert!(returned(&e, &format!("{}return t", nested(200))).is_err());
    still_runs(&e);
}

#[test]
fn a_script_returning_a_table_100_levels_deep_gets_it_back_whole() {
    let e = ScriptEngine::new().unwrap();
    let got = returned(&e, &format!("{}return t", nested(100))).unwrap();
    let expected = (0..100).fold(json!(1), |inner, _| json!([inner]));
    assert_eq!(got, expected);
}

#[test]
fn a_table_referenced_twice_without_a_cycle_is_returned_whole() {
    let e = ScriptEngine::new().unwrap();
    let got = returned(&e, "local a = {1, {x = 2}} return {a, a, {again = a}}").unwrap();
    let a = json!([1, {"x": 2}]);
    assert_eq!(got, json!([a, a, {"again": a}]));
}

#[test]
fn a_shallow_table_whose_shared_references_blow_up_the_result_is_a_script_error() {
    for grow in ["t = {t, t}", "t = {a = t, b = t}"] {
        let e = ScriptEngine::new().unwrap();
        // 20 levels: more than a million values once every reference is written out.
        assert!(returned(&e, &format!("local t = {{1}} for i = 1, 20 do {grow} end return t")).is_err(), "{grow}");
        still_runs(&e);
    }
}

#[test]
fn a_number_with_a_whole_value_is_returned_as_an_integer() {
    let e = ScriptEngine::new().unwrap();
    let got = returned(&e, "return {128 / 2, -6 / 2, 2.0, 1.5, 7, {n = 4 / 2}}").unwrap();
    assert_eq!(got, json!([64, -3, 2, 1.5, 7, {"n": 2}]));
}

fn device_with_recall(script: &str) -> osd::Device {
    let script = serde_json::to_string(script).unwrap();
    crate::common::device_of(&format!(
        r#"{{"$schema":"https://w3id.org/osd/0.6/device.schema.json","device":{{"name":"R","vendor":"V","osc_prefix":"/r"}},"capabilities":["lua"],
            "programs":{{"banks":[{{"name":"A","size":64}}],"recall_script":{script}}}}}"#
    ))
}

#[test]
fn a_whole_number_returned_by_a_recall_script_is_taken_as_a_byte() {
    for (script, messages) in [
        ("return {{192, 128 / 2}}", vec![vec![192u8, 64]]),
        ("return {240, 6 / 2, 510 / 2, 0.0, 247}", vec![vec![240, 3, 255, 0, 247]]),
    ] {
        let got = osc_bridge::programs::recall(&device_with_recall(script), "A", 1, None);
        assert_eq!(got, Ok(messages), "{script}");
    }
}

#[test]
fn a_number_that_is_not_a_byte_is_refused_from_a_recall_script() {
    for script in ["return {1.5}", "return {512 / 2}", "return {-2 / 2}"] {
        let got = osc_bridge::programs::recall(&device_with_recall(script), "A", 1, None);
        assert!(got.is_err(), "{script}: {got:?}");
    }
}

#[test]
fn json_encode_of_a_cyclic_or_too_deep_table_is_an_error_to_the_script() {
    let deep = nested(200);
    for build in CYCLES.iter().copied().chain([deep.as_str()]) {
        let e = ScriptEngine::new().unwrap();
        let got = returned(&e, &format!("{build}local ok = pcall(ob.json_encode, t) return {{ok = ok}}")).unwrap();
        assert_eq!(got, json!({"ok": false}), "{build}");
        still_runs(&e);
    }
}

#[test]
fn json_encode_writes_a_100_levels_deep_table_and_a_table_referenced_twice() {
    let e = ScriptEngine::new().unwrap();
    let code = format!("{}local a = {{2}} return {{deep = ob.json_encode(t), twice = ob.json_encode({{a, a}})}}", nested(100));
    let got = returned(&e, &code).unwrap();
    assert_eq!(got["deep"], json!(format!("{}1{}", "[".repeat(100), "]".repeat(100))));
    assert_eq!(got["twice"], json!("[[2],[2]]"));
}

// ---- the deadline inside the pattern functions ----------------------------------------------

/// A search that fails only after trying every way to split the subject: seconds of work.
const BACKTRACKING: &str = "local s, p = string.rep('a', 150), 'a*a*a*a*b' ";

#[test]
fn a_script_past_its_deadline_inside_a_pattern_function_is_interrupted() {
    for call in [
        "return string.find(s, p)",
        "return s:find(p)",
        "return s:match(p)",
        "return string.gmatch(s, p)()",
        "return s:gsub(p, '')",
    ] {
        let e = ScriptEngine::new().unwrap();
        let got = returned(&e, &format!("{BACKTRACKING}{call}"));
        let err = format!("{:#}", got.expect_err(call));
        assert!(err.contains("Timeout"), "{call}: {err}");
        still_runs(&e);
    }
}

// ---- what gsub builds stays under the memory cap --------------------------------------------

#[test]
fn a_gsub_whose_replacement_grows_past_the_memory_cap_is_a_script_error() {
    for call in [
        // One match written 2000 times, then 2000 matches of one byte written 2000 times each:
        // 4 MB or so, past the 1 MiB of the run.
        "return (string.rep('a', 2000):gsub('.+', string.rep('%0', 2000)))",
        "return (string.rep('a', 2000):gsub('.', string.rep('%0', 2000)))",
    ] {
        let e = ScriptEngine::new().unwrap();
        assert!(returned(&e, call).is_err(), "{call}");
        still_runs(&e);
    }
}

#[test]
fn a_gsub_past_the_memory_cap_stops_before_the_remaining_matches() {
    let e = ScriptEngine::new().unwrap();
    // 2000 matches replaced by 4000 bytes each: the cap is passed after some 260 of them.
    let code = "local n, big = 0, string.rep('b', 4000) \
        local ok = pcall(string.gsub, string.rep('a', 2000), 'a', function() n = n + 1 return big end) \
        return {ok = ok, stopped = n < 1000}";
    assert_eq!(returned(&e, code).unwrap(), json!({"ok": false, "stopped": true}));
    still_runs(&e);
}

// ---- the pattern functions keep the results of Lua 5.4 --------------------------------------

/// Every value the expression returns, each through the Lua tostring, joined by a bar.
fn results(expr: &str) -> String {
    let e = ScriptEngine::new().unwrap();
    let code = format!(
        "local function show(...) local r, o = table.pack(...), {{}} for i = 1, r.n do o[i] = tostring(r[i]) end return table.concat(o, '|') end return show({expr})"
    );
    returned(&e, &code).unwrap_or_else(|x| panic!("{expr}: {x:#}")).as_str().unwrap().to_string()
}

fn check(cases: &[(&str, &str)]) {
    for (expr, expected) in cases {
        assert_eq!(results(expr), *expected, "{expr}");
    }
}

#[test]
fn find_and_match_give_positions_captures_anchors_classes_and_plain_search() {
    check(&[
        (r"string.find('hello world', 'o w')", "5|7"),
        (r"('hello'):find('l+')", "3|4"),
        (r"string.find('hello', 'z')", "nil"),
        (r"string.find('hello', '')", "1|0"),
        (r"string.find('hello', 'l', -2)", "4|4"),
        (r"string.find('hello', '', 10)", "nil"),
        (r"string.find('a.b+c', '.b+', 1, true)", "2|4"),
        (r"string.find('key=val', '(%w+)=(%w+)')", "1|7|key|val"),
        (r"string.find(12345, 34)", "3|4"),
        (r"string.match('key = val', '^(%a+)%s*=%s*(%a+)$')", "key|val"),
        (r"string.match('xabc', '^abc')", "nil"),
        (r"string.match('abc123', '%d+')", "123"),
        (r"string.match('abc123', '%D+')", "abc"),
        (r"string.match('a1 B2', '[%u%d]+', 3)", "B2"),
        (r"string.match('hello', '[^h-l]+')", "e"),
        (r"string.match('aaa', 'a-b')", "nil"),
        (r"string.match('<a><b>', '<(.-)>')", "a"),
        (r"string.match('color', 'colou?r')", "color"),
        (r"string.match('a$b', 'a$b')", "a$b"),
        (r"string.match('hello', '()ll()')", "3|5"),
        (r"string.match('f(a(b)c)d', '%b()')", "(a(b)c)"),
        (r"string.match('THE (quick) fox', '%f[%a]%a+', 4)", "quick"),
        (r"string.find('THE', '%f[%A]')", "4|3"),
        (r#"string.match('say "hi" now', '(["])(.-)%1')"#, "\"|hi"),
        (r"string.byte(string.match('\240\1\247', '\240(.)\247'))", "1"),
        (r"string.find('a\0b\0', '%z')", "2|2"),
    ]);
}

#[test]
fn gmatch_iterates_over_every_match() {
    let e = ScriptEngine::new().unwrap();
    let got = returned(
        &e,
        "local out = {} for k, v in string.gmatch('a=1, b=2', '(%w+)=(%w+)') do out[#out + 1] = k .. v end
         for w in ('one two'):gmatch('%a+') do out[#out + 1] = w end
         for p in ('ab'):gmatch('()') do out[#out + 1] = tostring(p) end
         for w in string.gmatch('one two', '%a+', 4) do out[#out + 1] = w end return out",
    )
    .unwrap();
    assert_eq!(got, json!(["a1", "b2", "one", "two", "1", "2", "3", "two"]));
}

#[test]
fn gsub_replaces_by_string_table_or_function() {
    check(&[
        (r"string.gsub('hello world', 'o', '0')", "hell0 w0rld|2"),
        (r"('hello world'):gsub('(%w+)', '<%1>', 1)", "<hello> world|1"),
        (r"string.gsub('ab', '%w', '%0%0%%')", "aa%bb%|2"),
        (r"string.gsub('abc', '', '-')", "-a-b-c-|4"),
        (r"string.gsub('aaa', '^a', 'b')", "baa|1"),
        (r"string.gsub('abc', 'b', 5)", "a5c|1"),
        (r"string.gsub('$a $b', '%$(%w)', {a = 'x'})", "x $b|2"),
        (r"string.gsub('1 2', '%d', function(d) return d * 2 end)", "2 4|2"),
        (r"string.gsub('ab', '%a', function() return false end)", "ab|2"),
        (r"string.gsub('k=v', '(%w)=(%w)', '%2=%1')", "v=k|1"),
    ]);
}

#[test]
fn a_malformed_or_too_complex_pattern_is_a_script_error() {
    for call in [
        "string.find('a', '[a')",
        "string.match('a', '(a')",
        "string.match('a', 'a)')",
        "string.find('a', '%')",
        "string.find('a', '%f')",
        "string.find('a', '%b')",
        "string.gsub('a', 'a', '%2')",
        "string.gsub('a', 'a', function() return {} end)",
        "string.gmatch('a', '[')()",
        "string.find(string.rep('a', 300), string.rep('a?', 300))",
        "string.find('a', string.rep('(', 40))",
    ] {
        let e = ScriptEngine::new().unwrap();
        let err = returned(&e, &format!("return {call}")).expect_err(call);
        assert!(!format!("{err:#}").contains("Timeout"), "{call}: {err:#}");
        still_runs(&e);
    }
}

// ---- the other native loops -----------------------------------------------------------------

/// len(n) has a length of n by __len; zeros(n) also reads 0 everywhere, without any Lua code.
const PROXIES: &str = "
    local function len(n) return setmetatable({}, {__len = function() return n end}) end
    local function zeros(n) return setmetatable({}, {__len = function() return n end, __index = rawlen, __newindex = rawlen}) end ";

#[test]
fn a_table_function_over_more_than_a_million_elements_is_a_script_error() {
    for call in [
        "table.move({}, 1, 1100000, 2)",
        "table.move({}, -550000, 550000, 1, {})",
        "table.insert(len(1100000), 1, 0)",
        "table.remove(len(1100000), 1)",
        "table.sort(zeros(1100000))",
        "table.concat(zeros(1100000))",
        "table.concat(zeros(0), '', 1, 1100000)",
    ] {
        let e = ScriptEngine::new().unwrap();
        assert!(e.exec(&format!("{PROXIES}{call}"), Profile::PresetIngest).is_err(), "{call}");
        still_runs(&e);
    }
}

#[test]
fn the_table_functions_keep_their_results() {
    let e = ScriptEngine::new().unwrap();
    let got = returned(
        &e,
        "local t = {3, 1, 2} table.insert(t, 4) table.insert(t, 1, 0) local first = table.remove(t, 1) table.sort(t)
         local down = {1, 2, 3} table.sort(down, function(a, b) return a > b end)
         local moved = table.move({1, 2, 3}, 1, 3, 2)
         return {t = t, first = first, down = table.concat(down, ','), moved = moved, last = table.remove(moved)}",
    )
    .unwrap();
    assert_eq!(got, json!({"t": [1, 2, 3, 4], "first": 0, "down": "3,2,1", "moved": [1, 1, 2], "last": 3}));
}

#[test]
fn a_table_function_over_a_million_elements_is_accepted() {
    let e = ScriptEngine::new().unwrap();
    e.exec("table.move({}, 1, 1000000, 2)", Profile::PresetIngest).unwrap();
}

#[test]
fn an_empty_string_repeated_with_an_empty_separator_is_returned_at_once() {
    for call in ["string.rep('', 1 << 31, '')", "(''):rep(1 << 31)"] {
        let e = ScriptEngine::new().unwrap();
        // The loop lets the deadline be seen: a repetition that took its time ends in a timeout.
        let code = format!("local s = {call} for i = 1, 1000 do end assert(s == '')");
        e.exec(&code, Profile::PresetIngest).unwrap_or_else(|x| panic!("{call}: {x:#}"));
    }
}

// --- A script cannot outlive its deadline or budget by catching the stop ---

/// Runs `f` on its own thread (the engine is built there) and fails the test
/// instead of hanging when it does not return in time: a script that survives
/// its deadline never gives control back.
fn returns_in_time<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(20))
        .expect("the script must give control back with an error, not keep running")
}

fn exec_stops_with_timeout(code: &'static str, profile: Profile) {
    let msg = returns_in_time(move || {
        let e = ScriptEngine::new().unwrap();
        match e.exec(code, profile) {
            Ok(()) => "finished without error".to_string(),
            Err(err) => format!("{err:#}"),
        }
    });
    assert!(msg.contains("Timeout"), "{code}: expected the deadline error, got: {msg}");
}

#[test]
fn script_catching_the_deadline_error_in_a_loop_with_pcall_is_stopped() {
    exec_stops_with_timeout(
        "while true do pcall(function() while true do end end) end",
        Profile::Default,
    );
}

#[test]
fn script_catching_the_deadline_error_once_is_still_stopped() {
    exec_stops_with_timeout(
        "local ok = pcall(function() while true do end end); local x = 1; return x",
        Profile::Default,
    );
}

#[test]
fn script_catching_the_deadline_error_with_xpcall_is_stopped() {
    exec_stops_with_timeout(
        "while true do xpcall(function() while true do end end, function(m) return m end) end",
        Profile::PresetIngest,
    );
}

#[test]
fn script_whose_xpcall_error_handler_loops_is_stopped() {
    exec_stops_with_timeout(
        "while true do xpcall(function() error('x') end, function() while true do end end) end",
        Profile::Default,
    );
}

#[test]
fn script_catching_the_stop_with_coroutine_resume_in_a_loop_is_stopped() {
    exec_stops_with_timeout(
        "while true do coroutine.resume(coroutine.create(function() while true do end end)) end",
        Profile::Default,
    );
}

#[test]
fn script_catching_the_stop_with_coroutine_wrap_inside_pcall_is_stopped() {
    exec_stops_with_timeout(
        "while true do pcall(coroutine.wrap(function() while true do end end)) end",
        Profile::Default,
    );
}

#[test]
fn script_exhausting_its_instruction_budget_under_pcall_gets_the_deadline_error() {
    // Deterministic: the Default budget is 100k instructions, so a bounded
    // loop of 10M iterations under pcall can only end by the budget.
    exec_stops_with_timeout(
        "while true do pcall(function() local x = 0; for i = 1, 10000000 do x = x + i end end) end",
        Profile::Default,
    );
}

#[test]
fn ordinary_error_caught_by_pcall_within_time_behaves_as_before() {
    let e = ScriptEngine::new().unwrap();
    let v = e.eval_transform(
        "local ok, err = pcall(function() error('boom', 0) end); \
         local ok2, v2 = pcall(function() return 5 end); \
         local ok3 = xpcall(function() error('x') end, function(m) return m end); \
         if (not ok) and err == 'boom' and ok2 and v2 == 5 and not ok3 then return 42 end; return 0",
        0,
    ).unwrap();
    assert_eq!(v, 42);
}

#[test]
fn engine_runs_the_next_call_after_a_stop_with_its_own_deadline_and_budget() {
    let (after_deadline, after_budget, after_error, after_end) = returns_in_time(|| {
        let e = ScriptEngine::new().unwrap();
        let next = |e: &ScriptEngine| e.eval_transform("local ok = pcall(error, 'a', 0); return 7", 0);
        let _ = e.exec("while true do pcall(function() while true do end end) end", Profile::Default);
        let a = next(&e).map_err(|x| format!("{x:#}"));
        let _ = e.exec(
            "while true do pcall(function() local x = 0; for i = 1, 10000000 do x = x + i end end) end",
            Profile::Default,
        );
        let b = next(&e).map_err(|x| format!("{x:#}"));
        let _ = e.exec("error('ordinary')", Profile::Default);
        let c = next(&e).map_err(|x| format!("{x:#}"));
        let d = next(&e).map_err(|x| format!("{x:#}"));
        (a, b, c, d)
    });
    assert_eq!(after_deadline, Ok(7));
    assert_eq!(after_budget, Ok(7));
    assert_eq!(after_error, Ok(7));
    assert_eq!(after_end, Ok(7));
}

#[test]
fn caught_deadline_error_lets_no_emission_through_after_the_first_stop() {
    let (outcome, emitted) = returns_in_time(|| {
        let e = ScriptEngine::new().unwrap();
        let r = e.exec(
            "ob.emit_sysex({1}); \
             while true do pcall(function() while true do end end); ob.emit_sysex({2}) end",
            Profile::Default,
        );
        (r.map_err(|x| format!("{x:#}")), e.drain_emits().len())
    });
    assert!(outcome.expect_err("the run must end in error").contains("Timeout"));
    assert_eq!(emitted, 1, "only the emission made before the stop may stay");
}
