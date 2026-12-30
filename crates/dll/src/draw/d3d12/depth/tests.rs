use std::time::{Duration, Instant};

use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_11_0, Dxgi::Common::DXGI_SAMPLE_DESC};

use super::*;

const SIZE: [u32; 2] = [48, 28];

fn depth(device: &ID3D12Device, [width, height]: [u32; 2], format: DXGI_FORMAT) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made = None;
    // SAFETY: the description lives through the call.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_DEPTH_WRITE, None, &mut made)?;
    }
    made.ok_or_else(Error::empty)
}

#[test]
fn a_texel_of_the_scene_comes_out_of_the_games_own_list() -> Result<()> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the test owns all it makes, and waits for the GPU before it lets go.
    unsafe {
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        let device = device.ok_or_else(Error::empty)?;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        list.Close()?;
        let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 1, ..Default::default() };
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&heap)?;
        let view = heap.GetCPUDescriptorHandleForHeapStart();
        let mut picker = Picker::new(&device)?;
        for format in [DXGI_FORMAT_D16_UNORM, DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT] {
            allocator.Reset()?;
            list.Reset(&allocator, None)?;
            picker.click = Click::new(SIZE, [20, 13]).ok_or_else(Error::empty)?.asking(vec![[0, 0], [20, 13], [47, 27]]);
            picker.written.next(picker.read_at);
            let mut passes = Vec::new();
            // The scene is written twice, and cleared for the interface: its last depth counts.
            for (size, values) in [([24, 14], &[0.9f32][..]), (SIZE, &[0.7, 0.4, 1.]), (SIZE, &[0.8]), ([16, 16], &[0.1, 0.1, 0.1])] {
                let texture = depth(&device, size, format)?;
                device.CreateDepthStencilView(&texture, None, view);
                for value in values {
                    let state = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
                    list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, 0.2, 0, None);
                    let area = windows::Win32::Foundation::RECT { left: 20, top: 13, right: 21, bottom: 14 };
                    if size == SIZE {
                        list.ClearDepthStencilView(view, D3D12_CLEAR_FLAG_DEPTH, *value, 0, Some(&[area]));
                    }
                    picker.copy(&list, &texture, |back| turn(&list, &texture, back));
                    list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_DEPTH_WRITE, state)]);
                    list.ResourceBarrier(&[transition(&texture, state, D3D12_RESOURCE_STATE_DEPTH_WRITE)]);
                }
                passes.push(texture);
            }
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            assert_eq!(picker.written.choose(&picker.click), None);
            picker.end(&queue)?;
            let since = Instant::now();
            let sample = loop {
                if let Some(sample) = picker.read()? {
                    break sample;
                }
                assert!(since.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            };
            assert!((sample.depth - 0.4).abs() < 0.00002, "{format:?}: {sample:?}");
            // The square one texel wide is in the net as well.
            let [column, row] = [0, 1].map(|i| ((sample.at[i] - sample.corner[i]) / sample.step[i]).round() as usize);
            let other = (0..sample.net.len()).filter(|&at| (sample.net[at] - 0.4).abs() > 0.00002).count();
            assert!(sample.net[row * sample.sides[0] + column] == sample.depth && other == sample.net.len() - 1, "{format:?}: {other}");
            let points = sample.points.iter().map(|(_, depth)| *depth);
            assert!(points.zip([0.2, 0.4, 0.2]).all(|(depth, put)| (depth - put).abs() < 0.00002), "{format:?}: {:?}", sample.points);
            assert!(picker.click.why().ends_with("seen: 16x16x1"));
        }
    }
    Ok(())
}
