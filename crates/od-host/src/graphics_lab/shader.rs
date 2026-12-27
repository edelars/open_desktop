//! Bounded, hand-written SM 4.0 translator for the S10B laboratory profile.
//!
//! Token field meanings follow Microsoft's public Tokenized Program Format,
//! DirectX-Headers v1.614.1. This file contains no imported opcode tables or
//! decoder implementation; the accepted forms are deliberately enumerated.

use od_machine::graphics_lab::GraphicsStatus;

const MAX_PROGRAM_BYTES: usize = 4096;
const MAX_RECORDS: usize = 16;
const VERTEX_BYTES: usize = 36;

const OP_MOV: u32 = 54;
const OP_RET: u32 = 62;
const OP_CUSTOMDATA: u32 = 53;
const OP_DCL_INPUT: u32 = 95;
const OP_DCL_INPUT_PS_SIV: u32 = 100;
const OP_DCL_OUTPUT: u32 = 101;
const OP_DCL_OUTPUT_SIV: u32 = 103;

const TYPE_INPUT: u32 = 1;
const TYPE_OUTPUT: u32 = 2;
const TYPE_IMMEDIATE32: u32 = 4;
const SYSTEM_VALUE_POSITION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub position: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShaderIr {
    VertexPosition {
        source_register: u32,
        output_register: u32,
    },
    FragmentColor {
        rgba: [f32; 4],
        output_register: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranslatedShader {
    pub stage: Stage,
    pub ir: ShaderIr,
    pub msl: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderError {
    pub code: GraphicsStatus,
    pub stage: Stage,
    /// Zero-based word offset into the submitted program.
    pub word_offset: usize,
}

impl ShaderError {
    fn new(code: GraphicsStatus, stage: Stage, word_offset: usize) -> Self {
        Self {
            code,
            stage,
            word_offset,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Operand {
    kind: u32,
    register: u32,
}

/// Validates and translates one immutable little-endian token stream.
pub fn translate(bytes: &[u8], expected: Stage) -> Result<TranslatedShader, ShaderError> {
    if bytes.len() > MAX_PROGRAM_BYTES {
        return Err(ShaderError::new(GraphicsStatus::Limit, expected, 1));
    }
    if bytes.len() < 8 || bytes.len() % 4 != 0 {
        return Err(ShaderError::new(
            GraphicsStatus::Malformed,
            expected,
            bytes.len() / 4,
        ));
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
        .collect();
    let declared_len = words[1] as usize;
    if declared_len != words.len() {
        return Err(ShaderError::new(GraphicsStatus::Malformed, expected, 1));
    }

    let version = words[0];
    let actual = match version >> 16 {
        1 => Stage::Vertex,
        0 => Stage::Fragment,
        _ => return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, 0)),
    };
    if actual != expected {
        return Err(ShaderError::new(GraphicsStatus::Malformed, expected, 0));
    }
    if version & 0x0000_ff00 != 0 {
        return Err(ShaderError::new(GraphicsStatus::Malformed, expected, 0));
    }
    if version & 0xffff != 0x0040 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, 0));
    }

    let mut cursor = 2usize;
    let mut records = 0usize;
    let mut saw_instruction = false;
    let mut input_declared = false;
    let mut output_declared = false;
    let mut mov: Option<(Operand, Operand, [f32; 4])> = None;
    let mut saw_ret = false;

    while cursor < words.len() {
        let at = cursor;
        if saw_ret {
            return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
        }
        let token = words[cursor];
        let opcode = token & 0x7ff;
        if opcode == OP_CUSTOMDATA {
            return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, at));
        }
        let length = ((token >> 24) & 0x7f) as usize;
        if length == 0 {
            return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
        }
        let end = cursor
            .checked_add(length)
            .ok_or_else(|| ShaderError::new(GraphicsStatus::Malformed, expected, at))?;
        if end > words.len() {
            return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
        }
        records += 1;
        if records > MAX_RECORDS {
            return Err(ShaderError::new(GraphicsStatus::Limit, expected, at));
        }
        if token & (1 << 31) != 0 {
            return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, at));
        }
        let controls = token & 0x00ff_f800;
        let allowed_controls = if opcode == OP_DCL_INPUT_PS_SIV {
            0x0000_7800
        } else {
            0
        };
        if controls & !allowed_controls != 0 {
            return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, at));
        }
        match opcode {
            OP_DCL_INPUT => {
                if saw_instruction || expected != Stage::Vertex || input_declared {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                let (operand, next) = parse_register_operand(&words, at + 1, end, expected)?;
                if next != end {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, next));
                }
                if operand.kind != TYPE_INPUT || operand.register != 0 {
                    return Err(ShaderError::new(
                        GraphicsStatus::Malformed,
                        expected,
                        at + 1,
                    ));
                }
                input_declared = true;
            }
            OP_DCL_OUTPUT_SIV => {
                if saw_instruction || expected != Stage::Vertex || output_declared {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                let (operand, next) = parse_register_operand(&words, at + 1, end, expected)?;
                if next.checked_add(1) != Some(end) {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, next));
                }
                if operand.kind != TYPE_OUTPUT || operand.register != 0 {
                    return Err(ShaderError::new(
                        GraphicsStatus::Malformed,
                        expected,
                        at + 1,
                    ));
                }
                if words[next] != SYSTEM_VALUE_POSITION {
                    return Err(ShaderError::new(
                        GraphicsStatus::Unsupported,
                        expected,
                        next,
                    ));
                }
                output_declared = true;
            }
            OP_DCL_OUTPUT => {
                if saw_instruction || expected != Stage::Fragment || output_declared {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                let (operand, next) = parse_register_operand(&words, at + 1, end, expected)?;
                if next != end {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, next));
                }
                if operand.kind != TYPE_OUTPUT || operand.register != 0 {
                    return Err(ShaderError::new(
                        GraphicsStatus::Malformed,
                        expected,
                        at + 1,
                    ));
                }
                output_declared = true;
            }
            OP_DCL_INPUT_PS_SIV => {
                if saw_instruction || expected != Stage::Fragment || input_declared {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                // SM 4.0 pixel-input declaration carries interpolation mode in
                // bits 11..14, followed by an input operand and system value.
                let interpolation = (token >> 11) & 0xf;
                if interpolation != 4 {
                    return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, at));
                }
                let (operand, next) = parse_register_operand(&words, at + 1, end, expected)?;
                if next.checked_add(1) != Some(end) {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, next));
                }
                if operand.kind != TYPE_INPUT || operand.register != 0 {
                    return Err(ShaderError::new(
                        GraphicsStatus::Malformed,
                        expected,
                        at + 1,
                    ));
                }
                if words[next] != SYSTEM_VALUE_POSITION {
                    return Err(ShaderError::new(
                        GraphicsStatus::Unsupported,
                        expected,
                        next,
                    ));
                }
                input_declared = true;
            }
            OP_MOV => {
                saw_instruction = true;
                if mov.is_some() || length < 5 {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                let declarations_missing = match expected {
                    Stage::Vertex => !input_declared || !output_declared,
                    Stage::Fragment => !output_declared,
                };
                if declarations_missing {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                let (dst, src_at) = parse_register_operand(&words, at + 1, end, expected)?;
                if dst.kind != TYPE_OUTPUT || dst.register != 0 {
                    return Err(ShaderError::new(
                        GraphicsStatus::Malformed,
                        expected,
                        at + 1,
                    ));
                }
                let (src, value, next) = parse_source(&words, src_at, end, expected)?;
                if next != end {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, next));
                }
                match expected {
                    Stage::Vertex if src.kind == TYPE_INPUT && src.register == 0 => {
                        if value.is_some() {
                            return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                        }
                    }
                    Stage::Fragment if src.kind == TYPE_IMMEDIATE32 => {
                        let rgba = value.ok_or_else(|| {
                            ShaderError::new(GraphicsStatus::Malformed, expected, at)
                        })?;
                        for (index, component) in rgba.into_iter().enumerate() {
                            let bits = component.to_bits();
                            if bits != 0 && bits != 1.0f32.to_bits() {
                                return Err(ShaderError::new(
                                    GraphicsStatus::Unsupported,
                                    expected,
                                    src_at + 1 + index,
                                ));
                            }
                        }
                    }
                    Stage::Vertex | Stage::Fragment => {
                        return Err(ShaderError::new(
                            GraphicsStatus::Malformed,
                            expected,
                            src_at,
                        ));
                    }
                }
                mov = Some((dst, src, value.unwrap_or([0.0; 4])));
            }
            OP_RET => {
                saw_instruction = true;
                if length != 1 || mov.is_none() {
                    return Err(ShaderError::new(GraphicsStatus::Malformed, expected, at));
                }
                saw_ret = true;
            }
            _ => return Err(ShaderError::new(GraphicsStatus::Unsupported, expected, at)),
        }
        cursor = end;
    }

    if !saw_ret
        || !output_declared
        || mov.is_none()
        || (expected == Stage::Vertex && !input_declared)
    {
        return Err(ShaderError::new(
            GraphicsStatus::Malformed,
            expected,
            words.len(),
        ));
    }
    let (_, src, rgba) = mov.expect("checked above");
    let ir = match expected {
        Stage::Vertex => ShaderIr::VertexPosition {
            source_register: src.register,
            output_register: 0,
        },
        Stage::Fragment => ShaderIr::FragmentColor {
            rgba,
            output_register: 0,
        },
    };
    validate_ir(expected, &ir).map_err(|code| ShaderError::new(code, expected, words.len()))?;
    let msl = emit_msl(&ir);
    Ok(TranslatedShader {
        stage: expected,
        ir,
        msl,
    })
}

/// Checks the protocol's exact tightly packed 3 × float3 vertex payload.
pub fn validate_vertices(bytes: &[u8]) -> Result<[Vertex; 3], ShaderError> {
    if bytes.len() != VERTEX_BYTES {
        return Err(ShaderError::new(
            GraphicsStatus::BadArgument,
            Stage::Vertex,
            bytes.len() / 4,
        ));
    }
    let mut vertices = [Vertex { position: [0.0; 3] }; 3];
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        let bits = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let value = f32::from_bits(bits);
        let exponent = bits & 0x7f80_0000;
        let fraction = bits & 0x007f_ffff;
        if !value.is_finite() || (exponent == 0 && fraction != 0) {
            return Err(ShaderError::new(
                GraphicsStatus::BadArgument,
                Stage::Vertex,
                index,
            ));
        }
        let vertex = index / 3;
        let component = index % 3;
        let valid_range = match component {
            0 | 1 => (-1.0..=1.0).contains(&value),
            _ => (0.0..=1.0).contains(&value),
        };
        if !valid_range {
            return Err(ShaderError::new(
                GraphicsStatus::BadArgument,
                Stage::Vertex,
                index,
            ));
        }
        vertices[vertex].position[component] = value;
    }
    Ok(vertices)
}

fn parse_register_operand(
    words: &[u32],
    start: usize,
    end: usize,
    stage: Stage,
) -> Result<(Operand, usize), ShaderError> {
    if start >= end {
        return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
    }
    let token = words[start];
    if token & (1 << 31) != 0 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let components = token & 3;
    let mode = (token >> 2) & 3;
    let mask_or_swizzle = (token >> 4) & 0xff;
    let kind = (token >> 12) & 0xff;
    let dimensions = (token >> 20) & 3;
    if components != 2 || mode != 0 || mask_or_swizzle != 0xf || dimensions != 1 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    if (token & 0x7e00_0000) != 0 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let representation = (token >> 22) & 7;
    if representation != 0 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let index_at = start
        .checked_add(1)
        .ok_or_else(|| ShaderError::new(GraphicsStatus::Malformed, stage, start))?;
    if index_at >= end {
        return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
    }
    let register = words[index_at];
    Ok((Operand { kind, register }, index_at + 1))
}

fn parse_source(
    words: &[u32],
    start: usize,
    end: usize,
    stage: Stage,
) -> Result<(Operand, Option<[f32; 4]>, usize), ShaderError> {
    if start >= end {
        return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
    }
    let token = words[start];
    if token & (1 << 31) != 0 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let components = token & 3;
    let kind = (token >> 12) & 0xff;
    if components != 2 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let dimensions = (token >> 20) & 3;
    if kind == TYPE_IMMEDIATE32 {
        if dimensions != 0
            || ((token >> 22) & 7) != 0
            || (token & 0x7e00_0000) != 0
            || end.saturating_sub(start) != 5
            || token & 0x0000_0ffc != 0
        {
            return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
        }
        let mut value = [0.0; 4];
        for (i, component) in value.iter_mut().enumerate() {
            let bits = words[start + 1 + i];
            *component = f32::from_bits(bits);
            if stage != Stage::Fragment {
                let bad_encoding =
                    !component.is_finite() || (bits & 0x7f80_0000 == 0 && bits & 0x007f_ffff != 0);
                if bad_encoding {
                    return Err(ShaderError::new(
                        GraphicsStatus::Unsupported,
                        stage,
                        start + 1 + i,
                    ));
                }
            }
        }
        return Ok((Operand { kind, register: 0 }, Some(value), start + 5));
    }
    if (token >> 2) & 3 != 1 || (token >> 4) & 0xff != 0xe4 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let (operand, next) = parse_register_source(words, start, end, stage)?;
    Ok((operand, None, next))
}

fn parse_register_source(
    words: &[u32],
    start: usize,
    end: usize,
    stage: Stage,
) -> Result<(Operand, usize), ShaderError> {
    if start >= end {
        return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
    }
    let token = words[start];
    if token & (1 << 31) != 0 {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let kind = (token >> 12) & 0xff;
    if token & 3 != 2
        || (token >> 2) & 3 != 1
        || (token >> 4) & 0xff != 0xe4
        || (token >> 20) & 3 != 1
        || (token >> 22) & 7 != 0
        || token & 0x7e00_0000 != 0
    {
        return Err(ShaderError::new(GraphicsStatus::Unsupported, stage, start));
    }
    let index_at = start
        .checked_add(1)
        .ok_or_else(|| ShaderError::new(GraphicsStatus::Malformed, stage, start))?;
    if index_at >= end {
        return Err(ShaderError::new(GraphicsStatus::Malformed, stage, start));
    }
    Ok((
        Operand {
            kind,
            register: words[index_at],
        },
        index_at + 1,
    ))
}

fn validate_ir(stage: Stage, ir: &ShaderIr) -> Result<(), GraphicsStatus> {
    match (stage, ir) {
        (
            Stage::Vertex,
            ShaderIr::VertexPosition {
                source_register: 0,
                output_register: 0,
            },
        ) => Ok(()),
        (
            Stage::Fragment,
            ShaderIr::FragmentColor {
                rgba,
                output_register: 0,
            },
        ) if rgba.iter().all(|component| {
            component.to_bits() == 0 || component.to_bits() == 1.0f32.to_bits()
        }) =>
        {
            Ok(())
        }
        _ => Err(GraphicsStatus::Malformed),
    }
}

fn emit_msl(ir: &ShaderIr) -> String {
    match ir {
        ShaderIr::VertexPosition { .. } => concat!(
            "#include <metal_stdlib>\nusing namespace metal;\n",
            "struct ODVertexIn { float3 position [[attribute(0)]]; };\n",
            "struct ODVertexOut { float4 position [[position]]; };\n",
            "vertex ODVertexOut od_vertex(ODVertexIn in [[stage_in]]) {\n",
            "  ODVertexOut out;\n",
            "  out.position = float4(in.position, 1.0f);\n",
            "  return out;\n",
            "}\n"
        )
        .to_owned(),
        ShaderIr::FragmentColor { rgba, .. } => format!(
            "#include <metal_stdlib>\nusing namespace metal;\nfragment float4 od_fragment() {{ return float4({}.0f, {}.0f, {}.0f, {}.0f); }}\n",
            rgba[0] as u8, rgba[1] as u8, rgba[2] as u8, rgba[3] as u8,
        ),
    }
}

#[cfg(test)]
fn evaluate_ir(ir: &ShaderIr, position: [f32; 3]) -> Option<[f32; 4]> {
    match ir {
        ShaderIr::VertexPosition {
            source_register: 0,
            output_register: 0,
        } => Some([position[0], position[1], position[2], 1.0]),
        ShaderIr::FragmentColor {
            rgba,
            output_register: 0,
        } => Some(*rgba),
        _ => None,
    }
}

#[cfg(test)]
fn reference_position(position: [f32; 3]) -> [f32; 4] {
    [position[0], position[1], position[2], 1.0]
}

#[cfg(test)]
fn reference_color(rgba: [u8; 4]) -> [f32; 4] {
    rgba.map(f32::from)
}

#[cfg(any(test, feature = "graphics-lab"))]
pub fn vertex_program() -> Vec<u8> {
    let mut words = vec![version_word(Stage::Vertex), 0];
    push_instruction(
        &mut words,
        OP_DCL_INPUT,
        &[register_operand(TYPE_INPUT, 0), 0],
    );
    push_instruction(
        &mut words,
        OP_DCL_OUTPUT_SIV,
        &[register_operand(TYPE_OUTPUT, 0), 0, SYSTEM_VALUE_POSITION],
    );
    push_instruction(
        &mut words,
        OP_MOV,
        &[
            register_operand(TYPE_OUTPUT, 0),
            0,
            register_source(TYPE_INPUT, 0),
            0,
        ],
    );
    push_instruction(&mut words, OP_RET, &[]);
    finish_program(words)
}

#[cfg(any(test, feature = "graphics-lab"))]
pub fn fragment_program(rgba: [u8; 4]) -> Vec<u8> {
    let mut words = vec![version_word(Stage::Fragment), 0];
    push_instruction(
        &mut words,
        OP_DCL_OUTPUT,
        &[register_operand(TYPE_OUTPUT, 0), 0],
    );
    let mut mov = vec![register_operand(TYPE_OUTPUT, 0), 0, immediate_source()];
    mov.extend(rgba.into_iter().map(|channel| f32::from(channel).to_bits()));
    push_instruction(&mut words, OP_MOV, &mov);
    push_instruction(&mut words, OP_RET, &[]);
    finish_program(words)
}

/// Packs three clip-space positions as 36 little-endian XYZ32Float bytes.
#[cfg(any(test, feature = "graphics-lab"))]
pub(super) fn packed_vertices(points: [[f32; 3]; 3]) -> [u8; 36] {
    let mut bytes = [0; 36];
    for (index, value) in points.into_iter().flatten().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[cfg(any(test, feature = "graphics-lab"))]
fn version_word(stage: Stage) -> u32 {
    let program_type = match stage {
        Stage::Vertex => 1,
        Stage::Fragment => 0,
    };
    (program_type << 16) | 0x0040
}

#[cfg(any(test, feature = "graphics-lab"))]
fn register_operand(kind: u32, index: u32) -> u32 {
    let _ = index;
    2 | 0xf0 | (kind << 12) | (1 << 20)
}

#[cfg(any(test, feature = "graphics-lab"))]
fn register_source(kind: u32, index: u32) -> u32 {
    let _ = index;
    2 | (1 << 2) | (0xe4 << 4) | (kind << 12) | (1 << 20)
}

#[cfg(any(test, feature = "graphics-lab"))]
fn immediate_source() -> u32 {
    2 | (TYPE_IMMEDIATE32 << 12)
}

#[cfg(any(test, feature = "graphics-lab"))]
fn push_instruction(words: &mut Vec<u32>, opcode: u32, body: &[u32]) {
    let length = body.len() + 1;
    words.push(opcode | ((length as u32) << 24));
    words.extend_from_slice(body);
}

#[cfg(any(test, feature = "graphics-lab"))]
fn finish_program(mut words: Vec<u32>) -> Vec<u8> {
    words[1] = words.len() as u32;
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn words(program: &[u8]) -> Vec<u32> {
        program
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect()
    }

    fn status(program: &[u8], expected: Stage) -> (GraphicsStatus, Stage, usize) {
        let error = translate(program, expected).unwrap_err();
        (error.code, error.stage, error.word_offset)
    }

    #[test]
    fn valid_programs_build_typed_ir_and_canonical_msl() {
        let vertex = translate(&vertex_program(), Stage::Vertex).unwrap();
        assert_eq!(vertex.stage, Stage::Vertex);
        assert_eq!(
            vertex.ir,
            ShaderIr::VertexPosition {
                source_register: 0,
                output_register: 0
            }
        );
        assert!(vertex.msl.contains("float3 position [[attribute(0)]]"));
        assert!(vertex.msl.contains("float4(in.position, 1.0f)"));
        assert!(vertex.msl.contains("od_vertex"));

        let fragment = translate(&fragment_program([1, 0, 1, 1]), Stage::Fragment).unwrap();
        assert_eq!(
            fragment.ir,
            ShaderIr::FragmentColor {
                rgba: [1.0, 0.0, 1.0, 1.0],
                output_register: 0
            }
        );
        assert!(fragment.msl.contains("od_fragment"));
        assert!(fragment.msl.contains("float4(1.0f, 0.0f, 1.0f, 1.0f)"));
    }

    #[test]
    fn token_encoding_matches_independent_golden_words() {
        const VS_GOLDEN: [u32; 15] = [
            0x0001_0040,
            15,
            0x0300_005f,
            0x0010_10f2,
            0,
            0x0400_0067,
            0x0010_20f2,
            0,
            1,
            0x0500_0036,
            0x0010_20f2,
            0,
            0x0010_1e46,
            0,
            0x0100_003e,
        ];
        const PS_GOLDEN: [u32; 14] = [
            0x0000_0040,
            14,
            0x0300_0065,
            0x0010_20f2,
            0,
            0x0800_0036,
            0x0010_20f2,
            0,
            0x0000_4002,
            0x3f80_0000,
            0x0000_0000,
            0x3f80_0000,
            0x3f80_0000,
            0x0100_003e,
        ];
        assert_eq!(words(&vertex_program()), VS_GOLDEN);
        assert_eq!(words(&fragment_program([1, 0, 1, 1])), PS_GOLDEN);
        assert!(translate(&bytes(&VS_GOLDEN), Stage::Vertex).is_ok());
        assert!(translate(&bytes(&PS_GOLDEN), Stage::Fragment).is_ok());
    }

    #[test]
    fn optional_noperspective_pixel_position_is_accepted_and_other_modes_are_not() {
        let mut p = words(&fragment_program([1, 1, 0, 1]));
        let declaration = [0x0400_2064, 0x0010_10f2, 0, 1];
        p.splice(5..5, declaration);
        p[1] = p.len() as u32;
        assert!(translate(&bytes(&p), Stage::Fragment).is_ok());
        p[5] = (p[5] & !(0xf << 11)) | (3 << 11);
        assert_eq!(
            status(&bytes(&p), Stage::Fragment).0,
            GraphicsStatus::Unsupported
        );
    }

    #[test]
    fn every_truncated_prefix_is_malformed() {
        let cases = [
            (
                vertex_program(),
                Stage::Vertex,
                [2, 2, 2, 5, 5, 5, 5, 9, 9, 9, 9, 9, 14].as_slice(),
            ),
            (
                fragment_program([1, 1, 0, 1]),
                Stage::Fragment,
                [2, 2, 2, 5, 5, 5, 5, 5, 5, 5, 5, 13].as_slice(),
            ),
        ];
        for (stage_program, stage, expected_offsets) in cases {
            for len in 0..stage_program.len() {
                let expected_offset = if len < 8 || len % 4 != 0 { len / 4 } else { 1 };
                assert_eq!(
                    status(&stage_program[..len], stage),
                    (GraphicsStatus::Malformed, stage, expected_offset),
                    "byte prefix len {len}"
                );
            }
            let full = words(&stage_program);
            for prefix_len in 2..full.len() {
                let mut prefix = full[..prefix_len].to_vec();
                prefix[1] = prefix_len as u32;
                assert_eq!(
                    status(&bytes(&prefix), stage),
                    (
                        GraphicsStatus::Malformed,
                        stage,
                        expected_offsets[prefix_len - 2]
                    ),
                    "word prefix len {prefix_len}"
                );
            }
        }
    }

    #[test]
    fn length_and_word_alignment_are_checked() {
        let program = vertex_program();
        let mut mismatched = words(&program);
        mismatched[1] -= 1;
        assert_eq!(
            status(&bytes(&mismatched), Stage::Vertex),
            (GraphicsStatus::Malformed, Stage::Vertex, 1)
        );
        let mut extra = words(&program);
        extra.push(0);
        assert_eq!(
            status(&bytes(&extra), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );
        assert_eq!(
            status(&program[..program.len() - 1], Stage::Vertex).0,
            GraphicsStatus::Malformed
        );
        let mut at_limit = vec![0; MAX_PROGRAM_BYTES];
        at_limit[..4].copy_from_slice(&version_word(Stage::Vertex).to_le_bytes());
        at_limit[4..8].copy_from_slice(&((MAX_PROGRAM_BYTES / 4) as u32).to_le_bytes());
        assert_eq!(
            status(&at_limit, Stage::Vertex),
            (GraphicsStatus::Malformed, Stage::Vertex, 2)
        );
        assert_eq!(
            status(&vec![0; MAX_PROGRAM_BYTES + 4], Stage::Vertex),
            (GraphicsStatus::Limit, Stage::Vertex, 1)
        );
    }

    #[test]
    fn customdata_is_unsupported_before_instruction_length_decode() {
        const CUSTOMDATA: [u32; 4] = [0x0001_0040, 4, 53, 2];
        let error = translate(&bytes(&CUSTOMDATA), Stage::Vertex).unwrap_err();
        assert_eq!(error.code, GraphicsStatus::Unsupported);
        assert_eq!(error.stage, Stage::Vertex);
        assert_eq!(error.word_offset, 2);
    }

    #[test]
    fn reserved_version_bits_are_malformed_separately_from_other_profiles() {
        let mut reserved = words(&vertex_program());
        reserved[0] = 0x0001_0140;
        assert_eq!(
            status(&bytes(&reserved), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );

        let mut other_profile = words(&vertex_program());
        other_profile[0] = 0x0001_0050;
        assert_eq!(
            status(&bytes(&other_profile), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );
    }

    #[test]
    fn masks_swizzles_and_register_indices_are_rejected() {
        let mut program = words(&vertex_program());
        // MOV destination operand: version, length, two declarations, opcode.
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 1] = (program[mov_at + 1] & !0xf0) | 0x70;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );

        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 3] = (program[mov_at + 3] & !(0xff << 4)) | (0x39 << 4);
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );

        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 4] = 1;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );
    }

    #[test]
    fn wrong_stage_unknown_opcode_and_extended_forms_have_distinct_status() {
        assert_eq!(
            status(&vertex_program(), Stage::Fragment).0,
            GraphicsStatus::Malformed
        );
        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at] = (program[mov_at] & !0x7ff) | 7;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );
        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at] |= 1 << 31;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );
    }

    #[test]
    fn malformed_instruction_lengths_and_first_duplicate_error_are_checked() {
        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at] &= !(0x7f << 24);
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );

        let duplicate_program = {
            let mut p = vec![version_word(Stage::Fragment), 0];
            for _ in 0..16 {
                push_instruction(
                    &mut p,
                    OP_DCL_OUTPUT,
                    &[register_operand(TYPE_OUTPUT, 0), 0],
                );
            }
            finish_program(p)
        };
        assert_eq!(
            status(&duplicate_program, Stage::Fragment),
            (GraphicsStatus::Malformed, Stage::Fragment, 5)
        );
    }

    #[test]
    fn missing_register_index_and_instruction_tail_are_malformed() {
        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        // Cut off the source register index while keeping the advertised
        // instruction length internally consistent with the program header.
        program.remove(mov_at + 4);
        program[mov_at] = (program[mov_at] & !(0x7f << 24)) | (4 << 24);
        program[1] = program.len() as u32;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );

        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program.insert(mov_at + 5, 0xdead_beef);
        program[mov_at] = (program[mov_at] & !(0x7f << 24)) | (6 << 24);
        program[1] = program.len() as u32;
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );

        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 2] = 1; // v1 was never declared.
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Malformed
        );
    }

    #[test]
    fn opcode_control_bits_and_negative_zero_are_rejected() {
        let mut program = words(&vertex_program());
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at] |= 1 << 13; // MOV saturation.
        assert_eq!(
            status(&bytes(&program), Stage::Vertex).0,
            GraphicsStatus::Unsupported
        );
        assert!(translate(&fragment_program([0, 1, 0, 1]), Stage::Fragment).is_ok());
        let mut program = words(&fragment_program([0, 1, 0, 1]));
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 4] = 0x8000_0000;
        assert_eq!(
            status(&bytes(&program), Stage::Fragment).0,
            GraphicsStatus::Unsupported
        );
    }

    #[test]
    fn fragment_bad_literal_reports_the_first_component_word() {
        for component in 0..4 {
            for bad in [0.5f32, -0.0f32] {
                let mut program = words(&fragment_program([1, 0, 1, 1]));
                program[9 + component] = bad.to_bits();
                assert_eq!(
                    status(&bytes(&program), Stage::Fragment),
                    (GraphicsStatus::Unsupported, Stage::Fragment, 9 + component),
                    "component {component}, bits {:#010x}",
                    bad.to_bits()
                );
            }
        }
    }

    #[test]
    fn any_words_after_ret_are_malformed_before_decoding_the_next_token() {
        for trailing in [0x8100_003e, OP_CUSTOMDATA] {
            let mut program = words(&vertex_program());
            program.push(trailing);
            program[1] = program.len() as u32;
            assert_eq!(
                status(&bytes(&program), Stage::Vertex),
                (GraphicsStatus::Malformed, Stage::Vertex, 15),
                "trailing token {trailing:#010x}"
            );
        }
    }

    #[test]
    fn mov_reports_first_error_and_checks_declarations_before_operands() {
        let mut program = words(&fragment_program([1, 0, 1, 1]));
        program[9] = 0.5f32.to_bits();
        program[10] = f32::NAN.to_bits();
        assert_eq!(
            status(&bytes(&program), Stage::Fragment),
            (GraphicsStatus::Unsupported, Stage::Fragment, 9)
        );

        let mut program = words(&fragment_program([1, 0, 1, 1]));
        let mov_at = program
            .iter()
            .position(|word| word & 0x7ff == OP_MOV)
            .unwrap();
        program[mov_at + 1] = (program[mov_at + 1] & !(0xff << 12)) | (TYPE_INPUT << 12);
        program[mov_at + 4] = 0.5f32.to_bits();
        assert_eq!(
            status(&bytes(&program), Stage::Fragment),
            (GraphicsStatus::Malformed, Stage::Fragment, mov_at + 1)
        );

        let mut program = words(&fragment_program([1, 0, 1, 1]));
        program.drain(2..5); // Remove the required DCL_OUTPUT.
        program[1] = program.len() as u32;
        program[6] = f32::NAN.to_bits();
        assert_eq!(
            status(&bytes(&program), Stage::Fragment),
            (GraphicsStatus::Malformed, Stage::Fragment, 2)
        );

        let mut program = words(&fragment_program([1, 0, 1, 1]));
        program.drain(2..5); // Remove the required DCL_OUTPUT.
        program[1] = program.len() as u32;
        program[5] |= 1 << 31; // Unsupported extended immediate operand.
        assert_eq!(
            status(&bytes(&program), Stage::Fragment),
            (GraphicsStatus::Malformed, Stage::Fragment, 2)
        );

        let mut program = words(&vertex_program());
        program.drain(2..5); // Remove the required DCL_INPUT.
        program[1] = program.len() as u32;
        program[9] |= 1 << 31; // Unsupported extended register source.
        assert_eq!(
            status(&bytes(&program), Stage::Vertex),
            (GraphicsStatus::Malformed, Stage::Vertex, 6)
        );
    }

    #[test]
    fn fragment_color_changes_are_preserved_and_other_values_are_unsupported() {
        let first = translate(&fragment_program([1, 0, 0, 1]), Stage::Fragment).unwrap();
        let second = translate(&fragment_program([0, 1, 0, 1]), Stage::Fragment).unwrap();
        assert_ne!(first.msl, second.msl);
        assert_eq!(
            evaluate_ir(&first.ir, [0.0; 3]),
            Some(reference_color([1, 0, 0, 1]))
        );
        assert_eq!(
            evaluate_ir(&second.ir, [0.0; 3]),
            Some(reference_color([0, 1, 0, 1]))
        );
        let mut unsupported = words(&fragment_program([1, 0, 0, 1]));
        unsupported[9] = 2.0f32.to_bits();
        assert_eq!(
            status(&bytes(&unsupported), Stage::Fragment),
            (GraphicsStatus::Unsupported, Stage::Fragment, 9)
        );
    }

    #[test]
    fn ir_position_matches_independent_scalar_reference() {
        let shader = translate(&vertex_program(), Stage::Vertex).unwrap();
        let positions: [[f32; 3]; 3] = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.5], [0.0, 1.0, 1.0]];
        for p in positions {
            assert_eq!(evaluate_ir(&shader.ir, p), Some(reference_position(p)));
        }
    }

    #[test]
    fn vertex_payload_checks_exact_length_finite_normal_range_and_bounds() {
        let mut payload = Vec::new();
        let positions: [[f32; 3]; 3] = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.5], [0.0, 1.0, 1.0]];
        for p in positions {
            for component in p {
                payload.extend_from_slice(&component.to_le_bytes());
            }
        }
        let vertices = validate_vertices(&payload).unwrap();
        assert_eq!(vertices[1].position, [1.0, -1.0, 0.5]);
        assert_eq!(
            validate_vertices(&payload[..35]).unwrap_err().code,
            GraphicsStatus::BadArgument
        );
        assert_eq!(
            validate_vertices(&[payload.as_slice(), &[0]].concat())
                .unwrap_err()
                .code,
            GraphicsStatus::BadArgument
        );

        for value in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::from_bits(1),
            1.0001,
            -1.0001,
        ] {
            let mut invalid = payload.clone();
            invalid[..4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                validate_vertices(&invalid).unwrap_err().code,
                GraphicsStatus::BadArgument,
                "value {value:?}"
            );
        }
        let mut invalid_z = payload;
        invalid_z[8..12].copy_from_slice(&(-0.001f32).to_le_bytes());
        assert_eq!(
            validate_vertices(&invalid_z).unwrap_err().code,
            GraphicsStatus::BadArgument
        );
    }

    #[test]
    fn ir_revalidation_rejects_stage_or_register_mismatch() {
        assert_eq!(
            validate_ir(
                Stage::Fragment,
                &ShaderIr::VertexPosition {
                    source_register: 0,
                    output_register: 0
                }
            ),
            Err(GraphicsStatus::Malformed)
        );
        assert_eq!(
            validate_ir(
                Stage::Vertex,
                &ShaderIr::VertexPosition {
                    source_register: 1,
                    output_register: 0
                }
            ),
            Err(GraphicsStatus::Malformed)
        );
    }
}
