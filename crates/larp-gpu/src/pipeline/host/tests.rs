use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{E_ABORT, E_INVALIDARG};

use super::{Fallback, with_rect_fallback};

#[test]
#[ignore = "requires a hardware D3D12 device"]
fn drawn_root_layouts_create_on_the_device() {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the OS chooses the default adapter, writing to a live output.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.expect("device");
    let device = device.unwrap();
    for mesh in [false, true] {
        for pixel in [false, true] {
            let mut params = Vec::new();
            let first = if mesh { D3D12_SHADER_VISIBILITY_MESH } else { D3D12_SHADER_VISIBILITY_VERTEX };
            super::append_constants(&mut params, first, 4).unwrap();
            if pixel {
                super::append_constants(&mut params, D3D12_SHADER_VISIBILITY_PIXEL, 8).unwrap();
            }
            let flags = super::root_flags(false, true, mesh, pixel);
            let (_, bytes) = super::root_signature(&device, &params, &[], flags).expect("drawn layout");
            let old = super::root_flags(false, false, mesh, pixel);
            let (_, legacy) = super::root_signature(&device, &params, &[], old).expect("original layout");
            assert_ne!(bytes, legacy);
        }
    }
}

#[test]
fn amd_stage_permissions_follow_the_actual_graphics_stages() {
    use windows::Win32::Graphics::Direct3D12::*;
    use super::root_flags;
    for mesh in [false, true] {
        for pixel in [false, true] {
            assert_eq!(root_flags(true, true, mesh, pixel), D3D12_ROOT_SIGNATURE_FLAG_NONE);
            assert_eq!(root_flags(false, false, mesh, pixel), D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT);
            let f = root_flags(false, true, mesh, pixel);
            assert_eq!(f.contains(D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS), mesh);
            assert_eq!(f.contains(D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS), !mesh);
            assert_eq!(f.contains(D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS), !pixel);
            assert!(!f.contains(D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS));
            assert!(f.contains(D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS));
        }
    }
}

#[test]
fn leading_constants_skip_empty_stages_and_keep_registers_and_cost() {
    use windows::Win32::Graphics::Direct3D12::*;
    for first in [D3D12_SHADER_VISIBILITY_VERTEX, D3D12_SHADER_VISIBILITY_MESH] {
        for n in [0, 4, 12] {
            let mut params = Vec::new();
            assert_eq!(super::append_constants(&mut params, first, n), (n > 0).then_some((0, n)));
            let i = usize::from(n > 0);
            assert_eq!(super::append_constants(&mut params, D3D12_SHADER_VISIBILITY_PIXEL, 8), Some((i as u32, 8)));
            assert_eq!(super::root_dwords(&params), n + 8);
            assert_eq!(params[i].ShaderVisibility, D3D12_SHADER_VISIBILITY_PIXEL);
            for p in &params {
                assert_eq!(p.ParameterType, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS);
                // SAFETY: checked the active union variant above.
                let c = unsafe { p.Anonymous.Constants };
                assert_eq!((c.ShaderRegister, c.RegisterSpace), (0, super::USER_DATA_SPACE));
            }
        }
    }
}

/// What a creation does: made, refused by the host, or passed over
/// because its blob is on disk (`super::super::blobs::unless_on_disk`).
#[derive(Clone, Copy)]
enum Outcome {
    Made,
    Refused,
    PassedOver,
}

/// Runs [`with_rect_fallback`] with creations that end as `outcomes`, in
/// order; returns how it ended, the stages asked for, and the retries.
fn run(gs: bool, outcomes: &[Outcome]) -> (Fallback<u32>, Vec<bool>, u32) {
    // Like `super::super::blobs::passed_over`: about the last creation.
    let passed = Cell::new(false);
    let asked = RefCell::new(Vec::new());
    let retries = Cell::new(0);
    let made = with_rect_fallback(
        gs,
        |with_gs| {
            let mut asked = asked.borrow_mut();
            let outcome = outcomes[asked.len()];
            asked.push(with_gs);
            passed.set(matches!(outcome, Outcome::PassedOver));
            match outcome {
                Outcome::Made => Ok(7),
                Outcome::Refused => Err(E_INVALIDARG.into()),
                Outcome::PassedOver => Err(E_ABORT.into()),
            }
        },
        || passed.get(),
        || retries.set(retries.get() + 1),
    );
    (made, asked.into_inner(), retries.get())
}

#[test]
fn the_fallback_without_the_geometry_stage_passed_over_is_not_refused() {
    // The geometry stage refused, the pipeline without it on disk: a warm
    // start, nothing for the host to refuse.
    let (made, asked, retries) = run(true, &[Outcome::Refused, Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
    assert_eq!(asked, [true, false]);
    assert_eq!(retries, 1);
}

#[test]
fn a_pipeline_passed_over_with_the_geometry_stage_is_not_tried_without_it() {
    let (made, asked, retries) = run(true, &[Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
    assert_eq!(asked, [true]);
    assert_eq!(retries, 0);
}

#[test]
fn a_geometry_stage_the_host_refuses_falls_back_without_it() {
    let (made, asked, retries) = run(true, &[Outcome::Refused, Outcome::Made]);
    assert!(matches!(made, Fallback::Made(7, false)), "{made:?}");
    assert_eq!(asked, [true, false]);
    assert_eq!(retries, 1);
}

#[test]
fn refused_with_and_without_the_geometry_stage_is_refused() {
    let (made, asked, _) = run(true, &[Outcome::Refused, Outcome::Refused]);
    assert!(
        matches!(made, Fallback::Refused(ref e) if e.code() == E_INVALIDARG),
        "{made:?}"
    );
    assert_eq!(asked, [true, false]);
}

#[test]
fn a_pipeline_made_with_the_geometry_stage_keeps_it() {
    let (made, asked, retries) = run(true, &[Outcome::Made]);
    assert!(matches!(made, Fallback::Made(7, true)), "{made:?}");
    assert_eq!(asked, [true]);
    assert_eq!(retries, 0);
}

#[test]
fn without_a_geometry_stage_a_refusal_is_not_retried() {
    let (made, asked, retries) = run(false, &[Outcome::Refused]);
    assert!(matches!(made, Fallback::Refused(_)), "{made:?}");
    assert_eq!(asked, [false]);
    assert_eq!(retries, 0);
    let (made, ..) = run(false, &[Outcome::PassedOver]);
    assert!(matches!(made, Fallback::PassedOver), "{made:?}");
}
