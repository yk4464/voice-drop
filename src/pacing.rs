//! 实机离屏测量，不把桌面负载和显示器刷新率当作固定的测试条件。
use std::time::{Duration, Instant};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

pub fn measure(hwnd: HWND, frame: u32, duration: Duration, mut update: impl FnMut(Duration)) {
    let mut frames = Vec::new();
    let mut costs = Vec::new();
    let mut msg = MSG::default();
    let start = Instant::now();
    while start.elapsed() < duration {
        update(start.elapsed());
        unsafe {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                let before = Instant::now();
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if msg.hwnd == hwnd && msg.message == frame {
                    frames.push(Instant::now());
                    costs.push(before.elapsed().as_secs_f64() * 1000.);
                }
            } else {
                MsgWaitForMultipleObjectsEx(
                    0,
                    std::ptr::null(),
                    16,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
    }
    assert!(frames.len() > 2, "窗口未连续绘制");
    let mut gaps: Vec<_> = frames
        .windows(2)
        .map(|f| (f[1] - f[0]).as_secs_f64() * 1000.)
        .collect();
    let fps = 1000. * gaps.len() as f64 / gaps.iter().sum::<f64>();
    gaps.sort_by(f64::total_cmp);
    costs.sort_by(f64::total_cmp);
    let n = gaps.len();
    eprintln!(
        "提交帧率 {fps:.1} fps，间隔中位数 {:.2} ms，P95 {:.2} ms，P99 {:.2} ms，最长 {:.2} ms，超过 16.7 ms 的帧 {}/{n}，绘制耗时中位数 {:.3} ms，P95 {:.3} ms",
        gaps[n / 2],
        gaps[n * 95 / 100],
        gaps[n * 99 / 100],
        gaps[n - 1],
        gaps.iter().filter(|&&d| d > 16.7).count(),
        costs[n / 2],
        costs[n * 95 / 100]
    );
}
