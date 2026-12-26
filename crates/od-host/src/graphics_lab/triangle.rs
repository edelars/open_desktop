//! Standalone S10B-06 Metal draw verification. This is test-only and does not
//! participate in the S10B-02 queue or the VMHost product path.

use std::ptr;

use super::shader::{self, Stage};

const WIDTH: usize = 800;
const HEIGHT: usize = 600;
const OUTPUT_BYTES: usize = WIDTH * HEIGHT * 4;
const TIMEOUT_MS: u32 = 5_000;

#[repr(C)]
struct NativeSession {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct NativeFacts {
    event_value: u64,
    command_completed: u32,
    vertex_compile_count: u32,
    fragment_compile_count: u32,
    pipeline_create_count: u32,
}

unsafe extern "C" {
    fn od_graphics_lab_triangle_create(out: *mut *mut NativeSession) -> i32;
    fn od_graphics_lab_triangle_destroy(session: *mut NativeSession);
    #[cfg(test)]
    fn od_graphics_lab_triangle_last_committed_fault_mask_for_test(
        session: *mut NativeSession,
    ) -> u32;
    #[cfg(test)]
    fn od_graphics_lab_triangle_fail_next_wait_for_test(session: *mut NativeSession, mask: u32);
    fn od_graphics_lab_triangle_draw(
        session: *mut NativeSession,
        vertex_tokens: *const u8,
        vertex_tokens_len: usize,
        fragment_tokens: *const u8,
        fragment_tokens_len: usize,
        vertex_msl: *const u8,
        vertex_msl_len: usize,
        fragment_msl: *const u8,
        fragment_msl_len: usize,
        vertices: *const u8,
        clear_rgba: u32,
        clockwise_front: u32,
        vertex_key_hint: u64,
        fragment_key_hint: u64,
        pipeline_key_hint: u64,
        out_bgrx: *mut u8,
        out_len: usize,
        timeout_ms: u32,
        facts: *mut NativeFacts,
    ) -> i32;
}

struct Session(*mut NativeSession);

impl Session {
    fn new() -> Result<Self, i32> {
        let mut session = ptr::null_mut();
        let status = unsafe { od_graphics_lab_triangle_create(&mut session) };
        if status == 0 && !session.is_null() {
            Ok(Self(session))
        } else {
            Err(status)
        }
    }

    fn draw(
        &self,
        vertex_tokens: &[u8],
        fragment_tokens: &[u8],
        vertex_bytes: &[u8; 36],
        clear_rgba: u32,
        clockwise_front: bool,
        hints: CacheHints,
    ) -> Result<(Vec<u8>, NativeFacts), i32> {
        self.draw_with_timeout(
            vertex_tokens,
            fragment_tokens,
            vertex_bytes,
            clear_rgba,
            clockwise_front,
            hints,
            TIMEOUT_MS,
        )
    }

    fn draw_with_timeout(
        &self,
        vertex_tokens: &[u8],
        fragment_tokens: &[u8],
        vertex_bytes: &[u8; 36],
        clear_rgba: u32,
        clockwise_front: bool,
        hints: CacheHints,
        timeout_ms: u32,
    ) -> Result<(Vec<u8>, NativeFacts), i32> {
        // Validate immutable inputs and translate before native compilation or target mutation.
        let vertices =
            shader::validate_vertices(vertex_bytes).map_err(|error| error.code as i32)?;
        let vertex =
            shader::translate(vertex_tokens, Stage::Vertex).map_err(|error| error.code as i32)?;
        let fragment = shader::translate(fragment_tokens, Stage::Fragment)
            .map_err(|error| error.code as i32)?;
        check_vertex_values(&vertices)?;
        let vertex_msl = vertex.msl.as_bytes();
        let fragment_msl = fragment.msl.as_bytes();
        let mut output = Vec::new();
        output.try_reserve_exact(OUTPUT_BYTES).map_err(|_| 3)?;
        output.resize(OUTPUT_BYTES, 0);
        let mut facts = NativeFacts::default();
        let status = unsafe {
            od_graphics_lab_triangle_draw(
                self.0,
                vertex_tokens.as_ptr(),
                vertex_tokens.len(),
                fragment_tokens.as_ptr(),
                fragment_tokens.len(),
                vertex_msl.as_ptr(),
                vertex_msl.len(),
                fragment_msl.as_ptr(),
                fragment_msl.len(),
                vertex_bytes.as_ptr(),
                clear_rgba,
                u32::from(clockwise_front),
                hints.vertex,
                hints.fragment,
                hints.pipeline,
                output.as_mut_ptr(),
                output.len(),
                timeout_ms,
                &mut facts,
            )
        };
        if status == 0 {
            Ok((output, facts))
        } else {
            Err(status)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { od_graphics_lab_triangle_destroy(self.0) }
    }
}

#[derive(Clone, Copy)]
struct CacheHints {
    vertex: u64,
    fragment: u64,
    pipeline: u64,
}

fn check_vertex_values(vertices: &[shader::Vertex; 3]) -> Result<(), i32> {
    for vertex in vertices {
        for (component, value) in vertex.position.iter().enumerate() {
            let valid = match component {
                0 | 1 => (-1.0..=1.0).contains(value),
                _ => (0.0..=1.0).contains(value),
            };
            if !valid || !value.is_finite() {
                return Err(7);
            }
        }
    }
    Ok(())
}

fn reverse_declaration_order(program: &[u8]) -> Vec<u8> {
    let words: Vec<u32> = program
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    let first_len = ((words[2] >> 24) & 0x7f) as usize;
    let second_start = 2 + first_len;
    let second_len = ((words[second_start] >> 24) & 0x7f) as usize;
    let mut swapped = Vec::with_capacity(program.len());
    for word in words[..2]
        .iter()
        .chain(&words[second_start..second_start + second_len])
        .chain(&words[2..2 + first_len])
        .chain(&words[second_start + second_len..])
    {
        swapped.extend_from_slice(&word.to_le_bytes());
    }
    swapped
}

fn pack_rgba(rgba: [u8; 4]) -> u32 {
    u32::from(rgba[0])
        | (u32::from(rgba[1]) << 8)
        | (u32::from(rgba[2]) << 16)
        | (u32::from(rgba[3]) << 24)
}

fn edge(a: [i64; 2], b: [i64; 2], p: [i64; 2]) -> i64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

pub(super) fn integer_oracle(
    points: [[i32; 2]; 3],
    clockwise_front: bool,
    fill: [u8; 4],
    background: [u8; 4],
) -> (Vec<u8>, usize) {
    let vertices = points.map(|point| [i64::from(point[0]) * 2, i64::from(point[1]) * 2]);
    let area = edge(vertices[0], vertices[1], vertices[2]);
    let front = if clockwise_front { area > 0 } else { area < 0 };
    let mut result = Vec::with_capacity(OUTPUT_BYTES);
    let mut inside_count = 0;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let center = [(x * 2 + 1) as i64, (y * 2 + 1) as i64];
            let edges = [
                edge(vertices[0], vertices[1], center),
                edge(vertices[1], vertices[2], center),
                edge(vertices[2], vertices[0], center),
            ];
            let inside = front
                && edges
                    .iter()
                    .all(|value| if area > 0 { *value > 0 } else { *value < 0 });
            let rgba = if inside {
                inside_count += 1;
                fill
            } else {
                background
            };
            result.extend_from_slice(&[rgba[2], rgba[1], rgba[0], 0]);
        }
    }
    (result, inside_count)
}

pub(super) fn assert_frame(actual: &[u8], expected: &[u8]) {
    assert_eq!(actual.len(), OUTPUT_BYTES);
    assert_eq!(expected.len(), OUTPUT_BYTES);
    if actual != expected {
        let offset = actual
            .iter()
            .zip(expected)
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        panic!(
            "Metal/oracle mismatch at pixel {}, actual {:?}, expected {:?}",
            offset / 4,
            &actual[offset / 4 * 4..offset / 4 * 4 + 4],
            &expected[offset / 4 * 4..offset / 4 * 4 + 4]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::shader::packed_vertices;
    use super::*;
    use od_machine::graphics_lab::snapshot_input;
    use od_machine::{AccessWidth, GuestPhysicalAddress};

    const CLOCKWISE_POINTS: [[i32; 2]; 3] = [[400, 150], [600, 450], [200, 450]];
    const CLOCKWISE_CLIP: [[f32; 3]; 3] = [[0.0, 0.5, 0.0], [0.5, -0.5, 0.0], [-0.5, -0.5, 0.0]];
    const NAVY: [u8; 4] = [25, 25, 112, 255];
    const ALT_BACKGROUND: [u8; 4] = [32, 64, 96, 255];
    const YELLOW: [u8; 4] = [255, 255, 0, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const SQUARE_BACKGROUND: [u8; 4] = [37, 83, 149, 255];
    const SQUARE_TOP_LEFT: [f32; 3] = [-31.0 / 32.0, 7.0 / 8.0, 0.0];
    const SQUARE_TOP_RIGHT: [f32; 3] = [-19.0 / 32.0, 7.0 / 8.0, 0.0];
    const SQUARE_BOTTOM_RIGHT: [f32; 3] = [-19.0 / 32.0, 3.0 / 8.0, 0.0];
    const SQUARE_BOTTOM_LEFT: [f32; 3] = [-31.0 / 32.0, 3.0 / 8.0, 0.0];

    fn square_half_oracle(
        fill: [u8; 4],
        background: [u8; 4],
        first_half: bool,
    ) -> (Vec<u8>, usize, usize) {
        let mut frame = Vec::with_capacity(OUTPUT_BYTES);
        let mut covered = 0;
        let mut diagonal = 0;
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let u = x as i32 - 12;
                let v = y as i32 - 37;
                let in_square = (0..150).contains(&u) && (0..150).contains(&v);
                let on_diagonal = in_square && u + v == 150;
                let inside = in_square
                    && if first_half {
                        u + v < 150
                    } else {
                        u + v >= 150
                    };
                if inside {
                    covered += 1;
                }
                if on_diagonal && inside {
                    diagonal += 1;
                }
                let rgba = if inside { fill } else { background };
                frame.extend_from_slice(&[rgba[2], rgba[1], rgba[0], 0]);
            }
        }
        (frame, covered, diagonal)
    }

    fn assert_bgrx_pixel(frame: &[u8], x: usize, y: usize, rgba: [u8; 4]) {
        let offset = (y * WIDTH + x) * 4;
        assert_eq!(
            &frame[offset..offset + 4],
            &[rgba[2], rgba[1], rgba[0], 0],
            "pixel ({x}, {y})"
        );
    }

    #[test]
    fn real_metal_draw_matches_independent_full_frame_oracle_and_exact_cache_keys() {
        let session = Session::new().expect("system Metal device, queue, event, and target");
        let vertex_program = shader::vertex_program();
        let equivalent_vertex_program = reverse_declaration_order(&vertex_program);
        let yellow_program = shader::fragment_program([1, 1, 0, 1]);
        let red_program = shader::fragment_program([1, 0, 0, 1]);
        let vertices = packed_vertices(CLOCKWISE_CLIP);
        let hints = CacheHints {
            vertex: 0x11,
            fragment: 0x22,
            pipeline: 0x33,
        };

        let (yellow, first_facts) = session
            .draw(
                &vertex_program,
                &yellow_program,
                &vertices,
                pack_rgba(NAVY),
                true,
                hints,
            )
            .expect("compile and draw the translated yellow triangle");
        let (yellow_expected, inside) = integer_oracle(CLOCKWISE_POINTS, true, YELLOW, NAVY);
        assert_eq!(inside, 60_000);
        assert_eq!(WIDTH * HEIGHT - inside, 420_000);
        assert_frame(&yellow, &yellow_expected);
        assert_eq!(
            (
                first_facts.vertex_compile_count,
                first_facts.fragment_compile_count,
                first_facts.pipeline_create_count
            ),
            (1, 1, 1)
        );

        let (repeat, repeat_facts) = session
            .draw(
                &vertex_program,
                &yellow_program,
                &vertices,
                pack_rgba(NAVY),
                true,
                hints,
            )
            .expect("warm exact cache reuse");
        assert_frame(&repeat, &yellow_expected);
        assert_eq!(repeat_facts.event_value, first_facts.event_value + 1);
        assert_eq!(
            (
                repeat_facts.vertex_compile_count,
                repeat_facts.fragment_compile_count,
                repeat_facts.pipeline_create_count
            ),
            (1, 1, 1)
        );

        let (same_msl_different_tokens, token_facts) = session
            .draw(
                &equivalent_vertex_program,
                &yellow_program,
                &vertices,
                pack_rgba(NAVY),
                true,
                hints,
            )
            .expect("equal MSL from distinct valid token bytes");
        assert_frame(&same_msl_different_tokens, &yellow_expected);
        assert_eq!(
            (
                token_facts.vertex_compile_count,
                token_facts.fragment_compile_count,
                token_facts.pipeline_create_count
            ),
            (2, 1, 2)
        );

        // Deliberately reuse identical hash hints for different fragment tokens/MSL.
        let (red, red_facts) = session
            .draw(
                &equivalent_vertex_program,
                &red_program,
                &vertices,
                pack_rgba(ALT_BACKGROUND),
                true,
                hints,
            )
            .expect("exact comparison must survive forced hash collision");
        let (red_expected, red_inside) =
            integer_oracle(CLOCKWISE_POINTS, true, RED, ALT_BACKGROUND);
        assert_eq!(red_inside, 60_000);
        assert_frame(&red, &red_expected);
        assert_eq!(
            (
                red_facts.vertex_compile_count,
                red_facts.fragment_compile_count,
                red_facts.pipeline_create_count
            ),
            (2, 2, 3)
        );

        let reversed_points = [
            CLOCKWISE_POINTS[0],
            CLOCKWISE_POINTS[2],
            CLOCKWISE_POINTS[1],
        ];
        let reversed_clip = [CLOCKWISE_CLIP[0], CLOCKWISE_CLIP[2], CLOCKWISE_CLIP[1]];
        let reversed_vertices = packed_vertices(reversed_clip);
        let (culled, cull_facts) = session
            .draw(
                &equivalent_vertex_program,
                &red_program,
                &reversed_vertices,
                pack_rgba(ALT_BACKGROUND),
                true,
                hints,
            )
            .expect("back-face culling should discard reverse winding");
        let (culled_expected, culled_count) =
            integer_oracle(reversed_points, true, RED, ALT_BACKGROUND);
        assert_eq!(culled_count, 0);
        assert_frame(&culled, &culled_expected);
        let (counter_clockwise_front, winding_facts) = session
            .draw(
                &equivalent_vertex_program,
                &red_program,
                &reversed_vertices,
                pack_rgba(ALT_BACKGROUND),
                false,
                hints,
            )
            .expect("the same reversed vertices become front-facing when winding state changes");
        let (winding_expected, winding_inside) =
            integer_oracle(reversed_points, false, RED, ALT_BACKGROUND);
        assert_eq!(winding_inside, 60_000);
        assert_frame(&counter_clockwise_front, &winding_expected);
        assert_eq!(
            (
                winding_facts.vertex_compile_count,
                winding_facts.fragment_compile_count,
                winding_facts.pipeline_create_count
            ),
            (2, 2, 4)
        );
        assert_eq!(
            (
                cull_facts.vertex_compile_count,
                cull_facts.fragment_compile_count,
                cull_facts.pipeline_create_count
            ),
            (2, 2, 3)
        );
        assert_eq!(cull_facts.command_completed, 1);
        assert_eq!(cull_facts.event_value, red_facts.event_value + 1);
    }

    #[test]
    fn real_metal_square_halves_match_integer_top_left_coverage() {
        let session = Session::new().expect("system Metal session for square coverage");
        let vertex_program = shader::vertex_program();
        let red_program = shader::fragment_program([1, 0, 0, 1]);
        let yellow_program = shader::fragment_program([1, 1, 0, 1]);
        let clear = pack_rgba(SQUARE_BACKGROUND);
        let hints = CacheHints {
            vertex: 0x71,
            fragment: 0x82,
            pipeline: 0x93,
        };

        let first_vertices =
            packed_vertices([SQUARE_TOP_LEFT, SQUARE_TOP_RIGHT, SQUARE_BOTTOM_LEFT]);
        let (first, first_facts) = session
            .draw(
                &vertex_program,
                &red_program,
                &first_vertices,
                clear,
                true,
                hints,
            )
            .expect("draw the upper-left square half on Metal");
        let (first_expected, first_covered, first_diagonal) =
            square_half_oracle(RED, SQUARE_BACKGROUND, true);
        assert_eq!(first_covered, 11_325);
        assert_eq!(first_diagonal, 0);
        assert_eq!(first_facts.command_completed, 1);
        assert_eq!(first_facts.event_value, 1);
        assert_frame(&first, &first_expected);

        let second_vertices =
            packed_vertices([SQUARE_TOP_RIGHT, SQUARE_BOTTOM_RIGHT, SQUARE_BOTTOM_LEFT]);
        let (second, second_facts) = session
            .draw(
                &vertex_program,
                &yellow_program,
                &second_vertices,
                clear,
                true,
                hints,
            )
            .expect("draw the lower-right square half on Metal");
        let (second_expected, second_covered, second_diagonal) =
            square_half_oracle(YELLOW, SQUARE_BACKGROUND, false);
        assert_eq!(second_covered, 11_175);
        assert_eq!(second_diagonal, 149);
        assert_eq!(first_covered + second_covered, 22_500);
        assert_eq!(second_facts.command_completed, 1);
        assert_eq!(second_facts.event_value, first_facts.event_value + 1);
        assert_frame(&second, &second_expected);

        // Pixel centers on the top/left boundary are included; the opposite
        // geometric edges fall on the next pixel row/column and stay clear.
        assert_bgrx_pixel(&first, 12, 37, RED);
        assert_bgrx_pixel(&first, 12, 100, RED);
        assert_bgrx_pixel(&second, 161, 100, YELLOW);
        assert_bgrx_pixel(&second, 100, 186, YELLOW);
        assert_bgrx_pixel(&first, 162, 100, SQUARE_BACKGROUND);
        assert_bgrx_pixel(&second, 100, 187, SQUARE_BACKGROUND);

        // Pixel centers on the shared diagonal are owned only by the second draw.
        for (x, y) in [(13, 186), (87, 112), (161, 38)] {
            assert_bgrx_pixel(&first, x, y, SQUARE_BACKGROUND);
            assert_bgrx_pixel(&second, x, y, YELLOW);
        }

        let empty = [
            SQUARE_BACKGROUND[2],
            SQUARE_BACKGROUND[1],
            SQUARE_BACKGROUND[0],
            0,
        ]
        .repeat(WIDTH * HEIGHT);
        let middle = [-25.0 / 32.0, 5.0 / 8.0, 0.0];
        let rejected = [
            [SQUARE_TOP_LEFT; 3],
            [SQUARE_TOP_LEFT, middle, SQUARE_BOTTOM_RIGHT],
            [SQUARE_TOP_LEFT, SQUARE_BOTTOM_LEFT, SQUARE_TOP_RIGHT],
        ];
        let mut previous_event = second_facts.event_value;
        for (index, positions) in rejected.into_iter().enumerate() {
            let vertices = packed_vertices(positions);
            let (frame, facts) = session
                .draw(&vertex_program, &red_program, &vertices, clear, true, hints)
                .expect("degenerate or reversed draw completes with culling enabled");
            assert_frame(&frame, &empty);
            assert_eq!(
                facts.command_completed, 1,
                "rejected draw {index} completed"
            );
            assert_eq!(facts.event_value, previous_event + 1);
            previous_event = facts.event_value;
        }
    }

    #[test]
    fn missing_completion_or_event_loses_session_and_recovery_uses_new_session() {
        let vertex_program = shader::vertex_program();
        let fragment_program = shader::fragment_program([1, 1, 0, 1]);
        let vertices = packed_vertices(CLOCKWISE_CLIP);
        let hints = CacheHints {
            vertex: 1,
            fragment: 2,
            pipeline: 3,
        };
        let (expected, _) = integer_oracle(CLOCKWISE_POINTS, true, YELLOW, NAVY);
        let yellow_program = &fragment_program;
        let red_program = shader::fragment_program([1, 0, 0, 1]);
        let (independent_expected, independent_inside) =
            integer_oracle(CLOCKWISE_POINTS, true, RED, ALT_BACKGROUND);
        assert_eq!(independent_inside, 60_000);

        for missing_signal in [1, 2] {
            let independent = Session::new().expect("parallel independent Metal session");
            let (independent_before, independent_before_facts) = independent
                .draw(
                    &vertex_program,
                    &red_program,
                    &vertices,
                    pack_rgba(ALT_BACKGROUND),
                    true,
                    hints,
                )
                .expect("independent session renders before first session loss");
            assert_frame(&independent_before, &independent_expected);
            assert_eq!(independent_before_facts.event_value, 1);

            let session = Session::new().expect("new independent Metal session");
            let (warm_frame, warm_facts) = session
                .draw(
                    &vertex_program,
                    &fragment_program,
                    &vertices,
                    pack_rgba(NAVY),
                    true,
                    hints,
                )
                .expect("compile shaders and pipeline before fault injection");
            assert_frame(&warm_frame, &expected);
            assert_eq!(warm_facts.event_value, 1);
            unsafe { od_graphics_lab_triangle_fail_next_wait_for_test(session.0, missing_signal) };
            assert_eq!(
                session
                    .draw_with_timeout(
                        &vertex_program,
                        &fragment_program,
                        &vertices,
                        pack_rgba(NAVY),
                        true,
                        hints,
                        50
                    )
                    .err(),
                Some(15),
                "a missing completion or event times out"
            );
            assert_eq!(
                unsafe { od_graphics_lab_triangle_last_committed_fault_mask_for_test(session.0) },
                missing_signal,
                "the requested wait fault was recorded at command commit"
            );
            assert_eq!(
                session
                    .draw(
                        &vertex_program,
                        &fragment_program,
                        &vertices,
                        pack_rgba(NAVY),
                        true,
                        hints
                    )
                    .err(),
                Some(16),
                "a lost session rejects later work"
            );
            let (independent_after, independent_after_facts) = independent
                .draw(
                    &vertex_program,
                    &red_program,
                    &vertices,
                    pack_rgba(ALT_BACKGROUND),
                    true,
                    hints,
                )
                .expect("independent session remains usable after other session loss");
            assert_frame(&independent_after, &independent_expected);
            assert_eq!(independent_after_facts.event_value, 2);
            assert_eq!(
                (
                    independent_after_facts.vertex_compile_count,
                    independent_after_facts.fragment_compile_count,
                    independent_after_facts.pipeline_create_count
                ),
                (
                    independent_before_facts.vertex_compile_count,
                    independent_before_facts.fragment_compile_count,
                    independent_before_facts.pipeline_create_count
                ),
                "the independent session retains its exact cache"
            );
            let recovered = Session::new().expect("recovery starts a fresh session");
            let (frame, facts) = recovered
                .draw(
                    &vertex_program,
                    yellow_program,
                    &vertices,
                    pack_rgba(NAVY),
                    true,
                    hints,
                )
                .expect("fresh session compiles and draws");
            assert_frame(&frame, &expected);
            assert_eq!(facts.event_value, 1);
            assert_eq!(facts.command_completed, 1);
        }
    }

    #[test]
    fn invalid_vertex_input_fails_validation_before_native_draw() {
        let input = [0u8; 35];
        let error =
            shader::validate_vertices(&input).expect_err("short vertex input must be rejected");
        assert_eq!(error.code as u32, 7);
    }

    fn write_words(bus: &mut od_machine::MachineBus, gpa: u64, bytes: &[u8]) {
        assert_eq!(bytes.len() % 4, 0);
        for (index, word) in bytes.chunks_exact(4).enumerate() {
            bus.write_physical(
                GuestPhysicalAddress::new(gpa + (index * 4) as u64),
                AccessWidth::Dword,
                u64::from(u32::from_le_bytes(word.try_into().unwrap())),
                |_| {},
            )
            .expect("write isolated lab RAM");
        }
    }

    #[test]
    fn bus_snapshots_survive_source_ram_erasure_and_drive_real_metal_draw() {
        let mut lab = super::super::display::DisplayGraphicsLab::new(0x10_0000)
            .expect("isolated MachineBus RAM map");
        let vertex_bytes = packed_vertices(CLOCKWISE_CLIP);
        let vertex_program = shader::vertex_program();
        let fragment_program = shader::fragment_program([1, 1, 0, 1]);
        let vertex_gpa = 0x20_000;
        let shader_gpa = 0x21_000;
        let fragment_gpa = 0x22_000;

        write_words(&mut lab.bus, vertex_gpa, &vertex_bytes);
        write_words(&mut lab.bus, shader_gpa, &vertex_program);
        write_words(&mut lab.bus, fragment_gpa, &fragment_program);

        let vertices = snapshot_input(&mut lab.bus, 2, vertex_gpa, 36)
            .expect("snapshot OP2 positions")
            .try_into()
            .expect("OP2 snapshot is exactly 36 bytes");
        let vertex_snapshot =
            snapshot_input(&mut lab.bus, 3, shader_gpa, vertex_program.len() as u32)
                .expect("snapshot OP3 vertex stream");
        let fragment_snapshot =
            snapshot_input(&mut lab.bus, 4, fragment_gpa, fragment_program.len() as u32)
                .expect("snapshot OP4 fragment stream");

        write_words(&mut lab.bus, vertex_gpa, &[0; 36]);
        write_words(&mut lab.bus, shader_gpa, &vec![0; vertex_program.len()]);
        write_words(&mut lab.bus, fragment_gpa, &vec![0; fragment_program.len()]);

        let session = Session::new().expect("system Metal session");
        let (frame, facts) = session
            .draw(
                &vertex_snapshot,
                &fragment_snapshot,
                &vertices,
                pack_rgba(NAVY),
                true,
                CacheHints {
                    vertex: 0x101,
                    fragment: 0x202,
                    pipeline: 0x303,
                },
            )
            .expect("draw exclusively from immutable bus snapshots");
        let (expected, inside) = integer_oracle(CLOCKWISE_POINTS, true, YELLOW, NAVY);
        assert_eq!(inside, 60_000);
        assert_frame(&frame, &expected);
        assert_eq!(facts.command_completed, 1);
        assert_eq!(facts.event_value, 1);
    }
}
