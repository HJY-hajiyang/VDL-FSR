//! Full-resolution water resolve, adapted from Nerr/larp-nerr f73e22b
//! via aqu1nex (VODKA #533). See the paired tile and coordinate rules in
//! larp-shader's by_hash/code.rs. The title uses the half-size dispatch
//! record even when only the full-size record has been populated.

use super::*;

const RECORD_DISTANCE: u64 = 64;

type Extent = (u64, u32);

pub(super) struct FullRecord {
    pub address: u64,
    pub needs_split: bool,
}

// The +0 record counts four 8x8 groups per active 16x16 tile. We know
// the grid, not the GPU's active count. Only route a redirected record
// through the split pass when the grid can exceed the host X limit.
fn needs_split((width, height): Extent) -> bool {
    let tiles = width.div_ceil(16).saturating_mul(u64::from(height.div_ceil(16)));
    tiles > u64::from(crate::indirect::PART / 4)
}

// Settings and internal resolution can change during play. Report each
// observed layout once, with a hard limit for dynamic resolution. Repeated
// dispatches read only the initialised entries, even on recording workers.
type Layout = (Extent, Extent, bool);

fn first_layout(seen: &[std::sync::OnceLock<Layout>], layout: Layout) -> bool {
    for slot in seen {
        let mut first = false;
        let saved = slot.get_or_init(|| {
            first = true;
            layout
        });
        if *saved == layout {
            return first;
        }
    }
    false
}

fn full_record(
    records: &crate::indirect::Records,
    (start, bytes): (u64, u64),
    traced: Extent,
    written: Extent,
) -> Option<u64> {
    if traced != written || traced.0 == 0 || traced.1 == 0 || records.bytes < 12 {
        return None;
    }
    let offset = records.address.checked_sub(start)?;
    if offset % 4 != 0 || offset.checked_add(records.bytes)? > bytes {
        return None;
    }
    // A shadow may contain adjacent title buffers. Never redirect into
    // the preceding one, even if both addresses share the same copy.
    let at = records.address.checked_sub(RECORD_DISTANCE)?;
    (at >= start && at >= records.buffer_start).then_some(at)
}

// Heap::index accepts any byte in a slot. The descriptor reader needs a
// complete slot, even for the optional diagnostics at the end of the table.
fn view_handle(heap: &crate::descriptor::Heap, table: u64, offset_dwords: u32) -> Option<u64> {
    let handle = table.checked_add(u64::from(offset_dwords) * 4)?;
    (heap.handle(heap.index(handle)?)? == handle).then_some(handle)
}

impl State {
    pub(super) fn water_arguments(
        &self,
        pipeline: &HostPipeline,
        records: &crate::indirect::Records,
        span: (u64, u64),
    ) -> Option<FullRecord> {
        // CS_TemporalResolve2_Water: the title's temporal resolve at half size.
        if !pipeline
            .stages
            .first()
            .is_some_and(|s| s.shader.hash.eq_ignore_ascii_case("9a33a94e28209a2f"))
        {
            return None;
        }
        if std::env::var("LARP_WATER_FULLRES").is_ok_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
        }) {
            return None;
        }
        let stage = pipeline.stages.first()?;
        let &Root::Table(table) = self.roots_ref(true).get(1)? else {
            return None;
        };
        let heap = self.heap_of(table)?;
        if heap.samplers() {
            return None;
        }
        let extent = |offset: u32, kind| -> Option<Extent> {
            if !stage.translated().used.iter().any(|u| {
                u.root == RootType::Table
                    && u.slot == 1
                    && u.kind == kind
                    && u.table_offset_dwords == offset
            }) {
                return None;
            }
            let handle = view_handle(heap, table, offset)?;
            let view = crate::descriptor::view(handle)?;
            let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
            // SRV MostDetailedMip and UAV MipSlice are at different offsets.
            let (resource, mip) = match (kind, view) {
                (ResourceType::Srv, View::Shader(r, None))
                | (ResourceType::Uav, View::Unordered(r, _, None)) => (r, 0),
                (ResourceType::Srv, View::Shader(r, Some(d)))
                    if d[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32 =>
                {
                    (r, d[4])
                }
                (ResourceType::Uav, View::Unordered(r, _, Some(d)))
                    if d[1] == D3D12_UAV_DIMENSION_TEXTURE2D.0 as u32 =>
                {
                    (r, d[2])
                }
                _ => return None,
            };
            let copy = crate::resource::host_copy(resource as This)?;
            // SAFETY: the shared host copy retains the texture for this call.
            let desc = unsafe { copy.texture.GetDesc() };
            if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
                || mip >= u32::from(desc.MipLevels)
            {
                return None;
            }
            Some((
                desc.Width.checked_shr(mip)?.max(1),
                desc.Height.checked_shr(mip)?.max(1),
            ))
        };
        let traced = extent(104, ResourceType::Srv)?;
        let written = extent(128, ResourceType::Uav)?;
        let record = full_record(records, span, traced, written);
        static SEEN: [std::sync::OnceLock<Layout>; 16] = [const { std::sync::OnceLock::new() }; 16];
        if first_layout(&SEEN, (traced, written, record.is_some())) {
            // Only inspect the ray IDs for diagnostics. Missing metadata
            // must not disable the full-resolution dispatch correction.
            let ray_ids = extent(48, ResourceType::Srv);
            // The packed output branch uses a second UAV. Record its extent
            // without assuming which branch the per-dispatch constants select.
            let packed_output = extent(144, ResourceType::Uav);
            tracing::info!(
                ?traced,
                ?written,
                full_record = record.is_some(),
                split_grid = record.is_some() && needs_split(written),
                ?ray_ids,
                ?packed_output,
                "water reflections: temporal resolve"
            );
        }
        record.map(|address| FullRecord { address, needs_split: needs_split(written) })
    }

    /// The host texture behind the SRV/UAV at `(table slot, dword)`, its title
    /// resource and the view format the title's descriptor names, if any.
    fn host_view_at(&self, compute: bool, slot: u8, dword: u32) -> Option<(ID3D12Resource, usize, Option<u32>)> {
        let &Root::Table(table) = self.roots_ref(compute).get(usize::from(slot))? else {
            return None;
        };
        let handle = table + u64::from(dword) * 4;
        let view = crate::descriptor::view(handle)?;
        let (r, format) = match view {
            View::Shader(r, desc) => (r, desc.map(|d| d[0])),
            View::Unordered(r, _, desc) => (r, desc.map(|d| d[0])),
            _ => return None,
        };
        let texture = crate::resource::host_resource(r as This).cloned()?;
        Some((texture, r, format))
    }

    /// Runs the water reflection filter over the title's resolve output,
    /// right after its dispatch (`9a33a94e28209a2f`): our own pass reads the
    /// title's bound inputs and overwrites its two packed outputs.
    pub(super) fn water_filter(&mut self, list: &HostList, p: &HostPipeline) {
        let Some(stage) = p.stages.first() else { return };
        if !stage.shader.hash.eq_ignore_ascii_case("9a33a94e28209a2f") {
            return;
        }
        if !crate::water_filter::enabled() {
            crate::water_filter::note_disabled();
            return;
        }
        let Some((rays, _, _)) = self.host_view_at(true, 1, 48) else { return };
        let Some((distances, _, _)) = self.host_view_at(true, 1, 16) else { return };
        let Some((radiance, _, _)) = self.host_view_at(true, 1, 104) else { return };
        let Some((surfaces, _, _)) = self.host_view_at(true, 1, 80) else { return };
        let Some((depths, _, _)) = self.host_view_at(true, 1, 32) else { return };
        let Some((out0, _, _)) = self.host_view_at(true, 1, 128) else { return };
        let Some((out1, _, _)) = self.host_view_at(true, 1, 144) else { return };
        let Some(&Root::Table(table)) = self.roots_ref(true).get(1) else { return };
        let Some(heap) = self.heap_of(table) else { return };
        let Some(handle) = view_handle(heap, table, 152) else { return };
        let Some(View::Constant(address, size)) = crate::descriptor::view(handle) else { return };
        if size < 52 * 4 {
            return;
        }
        let mut buf = [0u8; 0x1e0];
        let len = (size as usize).min(buf.len());
        // SAFETY: title memory named by the bound constant view.
        if !crate::host::read_title(address as *const u8, &mut buf[..len]) {
            return;
        }
        let Some(cam) = crate::water_filter::Cam::parse(&buf[..len]) else { return };
        // SAFETY: live host textures.
        let desc = |t: &ID3D12Resource| unsafe { t.GetDesc() };
        let d = desc(&out0);
        if d.Width == 0 || d.Height == 0 || d.Format.0 as u32 != 42 {
            return;
        }
        let size = [d.Width as u32, d.Height as u32];
        let same = |t: &ID3D12Resource, formats: &[u32]| {
            let d = desc(t);
            d.Width == u64::from(size[0]) && d.Height == size[1] && formats.contains(&(d.Format.0 as u32))
        };
        if !same(&rays, &[42])
            || !same(&distances, &[34])
            || !same(&radiance, &[26])
            || !same(&surfaces, &[28])
            || !same(&depths, &[39, 40])
            || !same(&out1, &[42])
        {
            return;
        }
        let stronger = crate::water_filter::stronger();
        let input = crate::water_filter::Inputs {
            size,
            rays: &rays,
            distances: &distances,
            radiance: &radiance,
            surfaces: &surfaces,
            depths: &depths,
            out0: &out0,
            out1: &out1,
            cam,
            stronger,
            boost: if stronger { crate::water_filter::boost() } else { 1.0 },
            light: crate::water_filter::light(),
        };
        if crate::water_filter::run(list, &input) {
            // Our pass leaves its own heap, root signature and pipeline; the
            // title's next bind sets its own again.
            self.after_foreign(list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_resolve_preserves_tile_quarters_across_the_group_limit() {
        let part = crate::indirect::PART;
        assert!(!needs_split((127 * 16, 129 * 16))); // 16,383 tiles
        assert!(needs_split((2048, 2048))); // 16,384 tiles
        assert!(!needs_split((1920, 1080)));
        assert!(needs_split((3840, 2160)));
        for tiles in [16_383, 16_384, 240 * 135, 240 * 136] {
            let groups = tiles * 4;
            assert!(groups <= crate::indirect::SPLIT * part);
            let mut seen = vec![0u8; tiles as usize];
            for base in (0..groups).step_by(part as usize) {
                for local in 0..part.min(groups - base) {
                    // The translated group base is added before the shift
                    // and mask. Part two can begin on the fourth quarter.
                    let group = local + base;
                    let mask = &mut seen[(group >> 2) as usize];
                    let quarter = 1 << (group & 3);
                    assert_eq!(*mask & quarter, 0);
                    *mask |= quarter;
                }
            }
            assert!(seen.iter().all(|&mask| mask == 0xf));
        }
    }

    #[test]
    fn water_views_require_complete_slots_in_the_bound_heap() {
        let heap = crate::descriptor::test_view_heap();
        let table = heap.end() - 32 - 144 * 4;
        for offset in [48, 104, 128, 144] {
            assert_eq!(
                view_handle(&heap, table, offset),
                Some(table + u64::from(offset) * 4)
            );
        }
        // The old range check accepted a read starting four bytes from the end.
        assert!(heap.index(heap.end() - 4).is_some());
        assert_eq!(view_handle(&heap, table + 28, 144), None);
        assert_eq!(view_handle(&heap, table + 32, 144), None);
        assert_eq!(view_handle(&heap, u64::MAX - 3, 104), None);
    }

    #[test]
    fn water_reports_distinct_layouts_and_record_changes_with_a_limit() {
        let seen = [const { std::sync::OnceLock::new() }; 3];
        let full = (1280, 720);
        let half = (640, 360);
        assert!(first_layout(&seen, (half, full, false)));
        assert!(!first_layout(&seen, (half, full, false)));
        assert!(first_layout(&seen, (full, full, false)));
        assert!(first_layout(&seen, (full, full, true)));
        assert!(!first_layout(&seen, (half, full, false)));
        assert!(!first_layout(&seen, ((960, 540), (1920, 1080), false)));
    }

    #[test]
    fn water_record_requires_equal_nonzero_extents_and_both_records_in_one_buffer() {
        let full = (1920, 1080);
        let args = |address, bytes, buffer_start| crate::indirect::Records {
            address,
            bytes,
            buffer_start,
            counter: None,
        };
        let record = |offset: u64, traced| {
            full_record(&args(4096 + offset, 12, 4096), (4096, 96), traced, full)
        };
        assert_eq!(record(64, full), Some(4096));
        assert_eq!(record(84, full), Some(4116));
        for offset in [0, 60, 65, 88] {
            assert_eq!(record(offset, full), None);
        }
        for traced in [(960, 540), (960, 1080), (1920, 540)] {
            assert_eq!(record(64, traced), None);
        }
        // Both records are covered by the shadow but only the second
        // belongs to the resource passed to ExecuteIndirect.
        assert_eq!(full_record(&args(4160, 12, 4160), (4096, 96), full, full), None);
        assert_eq!(full_record(&args(64, 12, 0), (0, 96), (0, 0), (0, 0)), None);
        assert_eq!(full_record(&args(32, 12, 0), (0, 96), full, full), None);
        assert_eq!(full_record(&args(64, 8, 0), (0, 96), full, full), None);
        assert_eq!(
            full_record(&args(u64::MAX - 3, 12, 0), (0, u64::MAX), full, full),
            None
        );
    }
}
