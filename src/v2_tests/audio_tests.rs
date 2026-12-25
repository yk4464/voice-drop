use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::audio::render::{
    EditDoc, Span, export_doc, merge_files, render_pcm, slice_pcm, split_ranges, write_pcm_wav,
};
use crate::audio::{Excerpt, dsp, export_range, mixer, waveform};
use crate::config::{AudioSourceMode, DspConfig, Marker};
use crate::model::AudioFormat;

const RATE: usize = 48_000;

fn write_sine(path: &Path, secs: f64, freq: f32, amp: f32) {
    let count = (secs * RATE as f64).round() as usize;
    let pcm: Vec<i16> = (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            (t * freq * std::f32::consts::TAU).sin() * amp * 32_767.0
        })
        .map(|v| v.round() as i16)
        .collect();
    write_pcm_wav(&pcm, path).unwrap();
}

fn wav_seconds(path: &Path) -> f64 {
    let len = fs::metadata(path).unwrap().len();
    assert!(len > 44, "WAV 文件头不完整");
    (len - 44) as f64 / 2.0 / RATE as f64
}

#[test]
fn edit_doc_normalize_clamps_gain_speed_and_cleans_spans_and_markers() {
    let mut doc = EditDoc::full();
    doc.gain_db = 50.0;
    doc.speed = 10.0;
    doc.spans = vec![
        Span {
            start: 0.2,
            end: 0.6,
            speed: 1.5,
            silence: false,
        },
        Span {
            start: 0.8,
            end: 0.4,
            speed: 1.0,
            silence: false,
        }, // start >= end
        Span {
            start: -0.1,
            end: 0.3,
            speed: 1.0,
            silence: false,
        }, // 负起点
        Span {
            start: 0.5,
            end: 1.2,
            speed: 1.0,
            silence: false,
        }, // 超出 1.0
        Span {
            start: f64::NAN,
            end: 0.5,
            speed: 1.0,
            silence: false,
        },
        Span {
            start: 0.1,
            end: 0.4,
            speed: 0.01,
            silence: false,
        }, // speed < 0.05
        Span {
            start: 0.1,
            end: 0.4,
            speed: 100.0,
            silence: false,
        }, // speed > 64
    ];
    let mk = |pos: f64, label: &str| Marker {
        position: pos,
        label: label.to_string(),
        ..Marker::default()
    };
    doc.markers = vec![
        mk(0.5, "b"),
        mk(0.1, "a"),
        mk(0.105, "close"),
        mk(-1.0, "neg"),
        mk(f64::NAN, "nan"),
        mk(0.12, "c"),
    ];

    doc.normalize();
    assert_eq!(doc.gain_db, 18.0);
    assert_eq!(doc.speed, 2.0);
    assert_eq!(doc.spans.len(), 1);
    assert_eq!(doc.spans[0].start, 0.2);
    assert_eq!(doc.spans[0].end, 0.6);
    assert_eq!(doc.spans[0].speed, 1.5);

    // markers 过滤非法值后按位置升序，间距 < 0.01 的去重（0.105 与 0.1 合并，0.12 保留）
    let positions: Vec<f64> = doc.markers.iter().map(|m| m.position).collect();
    assert_eq!(positions.len(), 3);
    assert_eq!(positions, vec![0.1, 0.12, 0.5]);

    doc.gain_db = -50.0;
    doc.speed = 0.1;
    doc.normalize();
    assert_eq!(doc.gain_db, -12.0);
    assert_eq!(doc.speed, 0.5);

    doc.gain_db = f32::NAN;
    doc.speed = f32::INFINITY;
    doc.spans = vec![Span {
        start: 0.7,
        end: 0.7,
        speed: 1.0,
        silence: false,
    }];
    doc.normalize();
    assert_eq!(doc.gain_db, 0.0);
    assert_eq!(doc.speed, 1.0);
    assert_eq!(
        doc.spans,
        vec![Span::default()],
        "空 spans 或全非法 spans 回退默认整段"
    );

    assert!(EditDoc::full().is_identity());
    assert_eq!(EditDoc::full().single_source_range(), Some(0.0..1.0));
    assert_eq!(EditDoc::from_range(0.8..0.2).spans, vec![Span::default()]);
    let ranged = EditDoc::from_range(0.25..0.75);
    assert_eq!(ranged.range(), 0.25..0.75);
    assert_eq!(ranged.single_source_range(), Some(0.25..0.75));

    // AudioKey 忽略 bitrate_kbps（不影响解码 PCM），但受 gain_db 影响
    let mut a = EditDoc::full();
    let mut b = a.clone();
    a.bitrate_kbps = 64;
    b.bitrate_kbps = 192;
    assert_eq!(a.audio_key(), b.audio_key());
    b.gain_db = 3.0;
    assert_ne!(a.audio_key(), b.audio_key());
}

#[test]
fn edit_doc_delete_and_keep_range_durations_and_min_length_guard() {
    let mut doc = EditDoc::full();
    assert!(
        !doc.delete_range(0.2..0.4, 0.0),
        "source_secs <= 0 直接拒绝"
    );
    assert!(!doc.delete_range(0.5..0.5, 10.0), "空选区拒绝");

    // 10s 删掉 2s..4s -> 剩 8s、2 段
    assert!(doc.delete_range(0.2..0.4, 10.0));
    assert_eq!(doc.spans.len(), 2);
    assert!((doc.spans[0].start - 0.0).abs() < 1e-9 && (doc.spans[0].end - 0.2).abs() < 1e-9);
    assert!((doc.spans[1].start - 0.4).abs() < 1e-9 && (doc.spans[1].end - 1.0).abs() < 1e-9);
    assert!((doc.base_seconds(10.0) - 8.0).abs() < 1e-9);

    // 挖除几乎全部导致剩余不足 0.05s 时拒绝且 spans 不变
    let before = doc.spans.clone();
    assert!(!doc.delete_range(0.0..1.0, 10.0));
    assert_eq!(doc.spans, before);

    // keep_range 只保留选区
    let mut keep = EditDoc::full();
    assert!(keep.keep_range(0.25..0.75, 20.0));
    assert_eq!(keep.spans.len(), 1);
    assert!((keep.spans[0].start - 0.25).abs() < 1e-9 && (keep.spans[0].end - 0.75).abs() < 1e-9);
    assert!((keep.base_seconds(20.0) - 10.0).abs() < 1e-9);
    assert!(
        !keep.keep_range(0.1..0.101, 10.0),
        "保留不足 0.05s 的片段被拒绝"
    );

    // 跨多 span 删除并保留片段 speed / silence 属性
    let mut multi = EditDoc {
        spans: vec![
            Span {
                start: 0.0,
                end: 0.5,
                speed: 1.0,
                silence: false,
            },
            Span {
                start: 0.5,
                end: 1.0,
                speed: 2.0,
                silence: false,
            },
        ],
        ..EditDoc::full()
    };
    // base_seconds(10) = 5 + 2.5 = 7.5；删除 timeline 前 1/3（对应 source 前 1/3）后检查剩余
    let before_total = multi.base_seconds(10.0);
    assert!(multi.delete_range(0.0..0.5, 10.0));
    assert!(multi.base_seconds(10.0) < before_total);
    assert!(multi.spans.iter().all(|s| !s.silence));
}

#[test]
fn edit_doc_shorten_silence_keeps_head_and_tail_and_bounds() {
    // 40 秒、400 个 bins（每 bin 0.1s）：首尾静音贴边，中间两段 2s 与 3s 静音
    let mut peaks = vec![0.2f32; 400];
    for p in &mut peaks[0..50] {
        *p = 0.0005;
    }
    for p in &mut peaks[100..120] {
        *p = 0.0005;
    }
    for p in &mut peaks[200..230] {
        *p = 0.0005;
    }
    for p in &mut peaks[340..400] {
        *p = 0.0005;
    }

    let mut doc = EditDoc::full();
    let count = doc.shorten_silence(&peaks, 40.0, -45.0, 800, 200);
    assert_eq!(count, 2, "只压缩两段中间长静音，首尾静音不动");

    assert_eq!(doc.spans.len(), 5);
    let silent: Vec<&Span> = doc.spans.iter().filter(|s| s.silence).collect();
    assert_eq!(silent.len(), 2);
    for s in silent {
        assert!((s.end - s.start) > 0.0 && s.speed > 1.0);
    }
    // 首尾非 silence 段保持 speed=1.0 原样（首段从 0.0 开始、末段到 1.0 结束）
    assert_eq!(doc.spans.first().unwrap().start, 0.0);
    assert!(
        !doc.spans.first().unwrap().silence
            && (doc.spans.first().unwrap().speed - 1.0).abs() < 1e-9
    );
    assert_eq!(doc.spans.last().unwrap().end, 1.0);
    assert!(
        !doc.spans.last().unwrap().silence && (doc.spans.last().unwrap().speed - 1.0).abs() < 1e-9
    );

    // 原长 40s，挖去 2s + 3s 中间静音并各替换为 0.2s -> 35.4s
    assert!(
        (doc.output_seconds(40.0) - 35.4).abs() < 0.02,
        "实际 {}",
        doc.output_seconds(40.0)
    );

    // source_secs <= 0、target_ms == 0、无静音时不改动
    let snapshot = doc.clone();
    assert_eq!(doc.shorten_silence(&peaks, 0.0, -45.0, 800, 200), 0);
    assert_eq!(doc, snapshot);
    assert_eq!(doc.shorten_silence(&peaks, -1.0, -45.0, 800, 200), 0);
    assert_eq!(doc, snapshot);
    assert_eq!(doc.shorten_silence(&peaks, 40.0, -45.0, 800, 0), 0);
    assert_eq!(doc, snapshot);
    assert_eq!(doc.shorten_silence(&[], 40.0, -45.0, 800, 200), 0);
    assert_eq!(doc, snapshot);

    let mut loud_doc = EditDoc::full();
    assert_eq!(
        loud_doc.shorten_silence(&vec![0.5f32; 200], 20.0, -45.0, 800, 250),
        0
    );
    assert_eq!(loud_doc.spans, vec![Span::default()]);
}

#[test]
fn edit_doc_timeline_source_mapping_roundtrip_with_per_span_speed() {
    let mut doc = EditDoc {
        spans: vec![
            Span {
                start: 0.0,
                end: 0.2,
                speed: 1.0,
                silence: false,
            },
            Span {
                start: 0.3,
                end: 0.6,
                speed: 2.0,
                silence: false,
            },
            Span {
                start: 0.7,
                end: 1.0,
                speed: 0.5,
                silence: false,
            },
        ],
        speed: 1.5,
        ..EditDoc::full()
    };
    doc.normalize();
    // base_seconds = 0.2*30 + 0.3*30/2 + 0.3*30/0.5 = 6 + 4.5 + 18 = 28.5
    assert!((doc.base_seconds(30.0) - 28.5).abs() < 1e-9);
    assert!(
        (doc.output_seconds(30.0) - 19.0).abs() < 1e-9,
        "全局 speed=1.5 应作用于 output_seconds"
    );

    for source_frac in [0.0, 0.05, 0.1, 0.19, 0.35, 0.45, 0.58, 0.75, 0.85, 1.0] {
        let t = doc.source_to_timeline(source_frac, 30.0);
        let s = doc.timeline_to_source(t, 30.0);
        assert!(
            (s - source_frac).abs() < 1e-6,
            "source={source_frac} -> timeline={t} -> source={s}"
        );
    }
    for timeline_frac in [0.0, 0.1, 0.25, 0.5, 0.77, 1.0] {
        let s = doc.timeline_to_source(timeline_frac, 30.0);
        let t = doc.source_to_timeline(s, 30.0);
        assert!((t - timeline_frac).abs() < 1e-6);
    }

    assert_eq!(doc.timeline_to_source(-0.5, 30.0), 0.0);
    assert_eq!(doc.timeline_to_source(1.5, 30.0), 1.0);
    assert!(
        (doc.source_position_to_timeline(3.0, 30.0) - doc.source_to_timeline(0.1, 30.0)).abs()
            < 1e-12
    );
    assert_eq!(doc.source_position_to_timeline(1.0, 0.0), 0.0);
}

#[test]
fn excerpt_with_edit_boosted_and_marker_splitting() {
    let mut doc = EditDoc::full();
    doc.gain_db = 4.0;
    doc.spans = vec![Span {
        start: 0.1,
        end: 0.9,
        speed: 1.0,
        silence: false,
    }];

    let ex = Excerpt::with_edit(doc.clone(), None);
    assert_eq!(ex.edit(), Some(&doc));
    // selection 未指定时覆盖整个剪辑后时间线；源区间 0.1..0.9 已由 doc.spans 决定
    assert_eq!(ex.range, 0.0..1.0);
    assert_eq!(ex.gain(), 1.0);
    assert!(!ex.unchanged());

    let ex_sel = Excerpt::with_edit(doc.clone(), Some(0.25..0.75));
    assert_eq!(ex_sel.range, 0.25..0.75);
    assert_eq!(ex_sel.edit(), Some(&doc));

    let plain = Excerpt::from(0.0..1.0);
    assert!(plain.unchanged() && plain.edit().is_none());
    assert!(!Excerpt::from(0.1..1.0).unchanged());

    // boosted 只统计与选区相交的 bins，并夹紧在 0..=12 dB
    let mut peaks = vec![0.1f32; 100];
    peaks[0] = 0.99;
    peaks[24] = 0.99;
    let boosted = Excerpt::boosted(0.25..0.5, &peaks);
    assert_eq!(boosted.range, 0.25..0.5);
    let expected_gain = 10f32.powf(12.0 / 20.0);
    assert!((boosted.gain() - expected_gain).abs() < 1e-4);
    assert!(Excerpt::boosted(0.0..1.0, &[0.9; 100]).unchanged());
    assert_eq!(Excerpt::boosted(0.0..1.0, &[]).gain(), 1.0);

    // sorted_markers 只过滤越界并排序，不去重
    doc.markers = vec![
        Marker {
            position: 8.0,
            ..Marker::default()
        },
        Marker {
            position: 2.0,
            ..Marker::default()
        },
        Marker {
            position: 2.0,
            ..Marker::default()
        },
        Marker {
            position: -0.1,
            ..Marker::default()
        },
        Marker {
            position: 12.0,
            ..Marker::default()
        },
    ];
    let sorted = doc.sorted_markers(10.0);
    assert_eq!(
        sorted.iter().map(|m| m.position).collect::<Vec<_>>(),
        vec![2.0, 2.0, 8.0]
    );

    // split_ranges：边界 < 0.05s 与过密 < 0.05s 标记被忽略
    let m = |pos: f64| Marker {
        position: pos,
        ..Marker::default()
    };
    assert!(split_ranges(&[], 10.0) == vec![0.0..1.0]);
    assert!(split_ranges(&[m(1.0)], 0.0).is_empty());
    let ranges = split_ranges(&[m(0.01), m(2.0), m(2.03), m(5.0), m(9.99)], 10.0);
    assert_eq!(ranges, vec![0.0..0.2, 0.2..0.5, 0.5..1.0]);
}

#[test]
fn slice_pcm_and_dsp_pure_helpers() {
    let pcm: Vec<i16> = (0..1000).map(|i| i as i16).collect();
    assert_eq!(slice_pcm(&pcm, None).unwrap(), pcm);
    let part = slice_pcm(&pcm, Some(0.25..0.75)).unwrap();
    assert_eq!(part.len(), 500);
    assert_eq!(part[0], 250);
    assert_eq!(part[499], 749);
    assert!(slice_pcm(&pcm, Some(-0.1..0.5)).is_err());
    assert!(slice_pcm(&pcm, Some(0.2..1.1)).is_err());
    assert!(slice_pcm(&pcm, Some(0.5..0.5)).is_err());
    assert!(
        slice_pcm(&pcm, Some(0.0..0.0001)).is_err(),
        "不足一个采样帧拒绝"
    );

    // crossfade_join：拼接长度与不削波/不回绕
    let mut base = vec![10_000i16; 1000];
    let next = vec![-10_000i16; 1000];
    dsp::crossfade_join(&mut base, &next, 200);
    assert_eq!(base.len(), 1800);
    assert!(base.iter().all(|s| (-10_000..=10_000).contains(s)));
    assert!(base[..800].iter().all(|&s| s == 10_000));
    assert!(base[1000..].iter().all(|&s| s == -10_000));

    // fade 大于输入长度时夹紧不 panic
    let mut short_base = vec![1000i16; 10];
    dsp::crossfade_join(&mut short_base, &[2000i16; 20], 100);
    assert_eq!(short_base.len(), 20);
    assert!(short_base.iter().all(|&s| (1000..=2000).contains(&s)));

    // fade=0 时直接拼接
    let mut concat = vec![1i16, 2];
    dsp::crossfade_join(&mut concat, &[3, 4], 0);
    assert_eq!(concat, vec![1, 2, 3, 4]);

    // detect_silence_regions：区间在 0..=1 内，识别 0.8s 静音并滤掉 0.7s 短静音
    let mut peaks = vec![0.5f32; 100];
    for p in &mut peaks[10..18] {
        *p = 0.001; // 1.0s..1.8s = 0.8s
    }
    for p in &mut peaks[40..47] {
        *p = 0.001; // 4.0s..4.7s = 0.7s，小于 800ms 最小静音
    }
    let regions = dsp::detect_silence_regions(&peaks, 10.0, -40.0, 800);
    assert_eq!(regions.len(), 1, "应只识别出 0.8s 静音：{regions:?}");
    for (a, b) in &regions {
        assert!(*a >= 0.0 && *a < *b && *b <= 1.0);
    }
    assert!((regions[0].0 - 0.1).abs() < 1e-5 && (regions[0].1 - 0.18).abs() < 1e-5);
    assert!(dsp::detect_silence_regions(&peaks, 0.0, -40.0, 800).is_empty());
    assert!(dsp::detect_silence_regions(&[], 10.0, -40.0, 800).is_empty());
}

#[test]
fn mixer_rank_device_names_and_record_options_defaults() {
    let devices = vec![
        "Realtek Speakers".to_string(),
        "USB Mic Pro".to_string(),
        "Logitech Headset".to_string(),
        "Webcam Mic".to_string(),
    ];
    let preferred = vec![
        "USB Mic".to_string(),
        "headset".to_string(),
        "usb".to_string(),
    ];
    assert_eq!(
        mixer::rank_device_names(&preferred, &devices),
        vec![
            "USB Mic Pro",
            "Logitech Headset",
            "Realtek Speakers",
            "Webcam Mic"
        ]
    );
    assert_eq!(mixer::rank_device_names(&[], &devices), devices);
    assert!(mixer::rank_device_names(&["不存在的设备".to_string()], &devices).len() == 4);
    assert!(mixer::rank_device_names(&preferred, &[]).is_empty());

    let opts = mixer::RecordOptions::default();
    assert_eq!(opts.source_mode, AudioSourceMode::Mic);
    assert_eq!(opts.mic_gain, 1.0);
    assert_eq!(opts.system_gain, 1.0);
    assert_eq!(opts.dsp, DspConfig::default());
    assert_eq!(opts.silence_warn, Duration::from_secs(3));
    assert_eq!(opts.max_duration, Duration::ZERO);
    assert_eq!(opts.segment_duration, Duration::ZERO);
    assert!(!opts.live_opus);
    assert!(
        !opts
            .force_device_change
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    assert!(opts.restart.is_none());

    // 构造 MixEvent 值确认公开变体字段可用（纯数据，不采集）
    let ev = mixer::MixEvent::Levels {
        mic_peak: 0.5,
        system_peak: 0.2,
        mixed_peak: 0.6,
        silent: false,
        mic_online: true,
    };
    match ev {
        mixer::MixEvent::Levels {
            mic_peak,
            silent,
            mic_online,
            ..
        } => {
            assert_eq!(mic_peak, 0.5);
            assert!(!silent && mic_online);
        }
        _ => panic!("期望 Levels 事件"),
    }
}

#[test]
fn render_pcm_edited_wav_duration_gain_and_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src.wav");
    write_sine(&src, 4.0, 220.0, 0.5);

    let full = render_pcm(&src, false, &EditDoc::full(), &|| false).unwrap();
    assert_eq!(full.len(), 4 * RATE);
    assert!(full.iter().any(|&s| s.abs() > 1000));

    // 挖掉中间 0.4..0.6（0.4*4=1.6s 到 2.4s，共 0.8s）-> 剩约 3.2s
    let mut doc = EditDoc::full();
    assert!(doc.delete_range(0.4..0.6, 4.0));
    let cut = render_pcm(&src, false, &doc, &|| false).unwrap();
    let secs = cut.len() as f64 / RATE as f64;
    assert!((secs - 3.2).abs() < 0.03, "挖除后应约 3.2s，实际 {secs}");
    assert!(
        cut.iter().all(|s| s.unsigned_abs() <= 32700),
        "渲染输出夹紧避免削波回绕"
    );

    // 大增益夹紧后仍不回绕（采样不会从正跳成负满幅）
    let mut loud_doc = EditDoc::full();
    loud_doc.gain_db = 50.0;
    let loud = render_pcm(&src, false, &loud_doc, &|| false).unwrap();
    assert!(loud.iter().all(|s| (-32700..=32700).contains(s)));
    assert_eq!(loud.iter().map(|s| s.unsigned_abs()).max(), Some(32700));
    let mean_abs =
        |v: &[i16]| v.iter().map(|s| f64::from(s.unsigned_abs())).sum::<f64>() / v.len() as f64;
    assert!(
        mean_abs(&loud) > mean_abs(&full) * 1.5,
        "大增益后平均能量应显著放大"
    );

    // 取消回调立即返回 Err
    assert!(render_pcm(&src, false, &EditDoc::full(), &|| true).is_err());
    let cancel_dest = tmp.path().join("cancelled.wav");
    assert!(
        export_doc(
            &src,
            false,
            &cancel_dest,
            AudioFormat::Wav,
            &EditDoc::full(),
            None,
            || true
        )
        .is_err()
    );
    assert!(!cancel_dest.exists());
}

#[test]
fn export_doc_wav_selection_overwrite_guards_and_speed_tolerance() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src.wav");
    write_sine(&src, 4.0, 300.0, 0.5);

    // speed = 1.0 + 选区 0.25..0.75 -> 精确导出 2 秒 PCM
    let out_wav = tmp.path().join("out.wav");
    export_doc(
        &src,
        false,
        &out_wav,
        AudioFormat::Wav,
        &EditDoc::full(),
        Some(0.25..0.75),
        || false,
    )
    .unwrap();
    assert!(out_wav.exists());
    assert_eq!(
        fs::metadata(&out_wav).unwrap().len(),
        44 + (2 * RATE) as u64 * 2
    );
    assert!((wav_seconds(&out_wav) - 2.0).abs() < 1e-6);

    // 同名文件拒绝覆盖且原文件字节不变
    let before_bytes = fs::read(&out_wav).unwrap();
    assert!(
        export_doc(
            &src,
            false,
            &out_wav,
            AudioFormat::Wav,
            &EditDoc::full(),
            None,
            || false
        )
        .is_err()
    );
    assert_eq!(fs::read(&out_wav).unwrap(), before_bytes);

    // 扩展名与导出格式不符时拒绝
    let bad_ext = tmp.path().join("wrong.mp3");
    assert!(
        export_doc(
            &src,
            false,
            &bad_ext,
            AudioFormat::Wav,
            &EditDoc::full(),
            None,
            || false
        )
        .is_err()
    );
    assert!(!bad_ext.exists());

    // 变速导出（1.25x）：输出时长按 ±20% 容差断言，不绑定内部变速细节
    let mut fast = EditDoc::full();
    fast.speed = 1.25;
    let fast_wav = tmp.path().join("fast.wav");
    export_doc(
        &src,
        false,
        &fast_wav,
        AudioFormat::Wav,
        &fast,
        None,
        || false,
    )
    .unwrap();
    let expected_secs = 4.0 / 1.25; // 3.2s
    let got_secs = wav_seconds(&fast_wav);
    assert!(
        (got_secs - expected_secs).abs() <= expected_secs * 0.2,
        "变速导出时长 {got_secs} 偏离 {expected_secs} 超过 20%"
    );
}

#[test]
fn export_doc_mp3_and_ogg_produce_nonempty_files() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src.wav");
    write_sine(&src, 2.0, 440.0, 0.5);
    let mut doc = EditDoc::full();
    doc.bitrate_kbps = 128;

    let mp3 = tmp.path().join("out.mp3");
    export_doc(&src, false, &mp3, AudioFormat::Mp3, &doc, None, || false).unwrap();
    assert!(mp3.exists() && fs::metadata(&mp3).unwrap().len() > 0);

    let ogg = tmp.path().join("out.ogg");
    export_doc(&src, false, &ogg, AudioFormat::Ogg, &doc, None, || false).unwrap();
    let ogg_bytes = fs::read(&ogg).unwrap();
    assert!(ogg_bytes.len() > 100 && ogg_bytes.starts_with(b"OggS"));
}

#[test]
fn export_range_waveform_and_merge_files_work_on_temp_files() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a.wav");
    let b = tmp.path().join("b.wav");
    write_sine(&a, 1.5, 220.0, 0.5);
    write_sine(&b, 1.5, 440.0, 0.5);

    // waveform 峰值范围与 bins 参数校验
    let peaks = waveform(&a, false, 50, || false).unwrap();
    assert_eq!(peaks.len(), 50);
    assert!(
        peaks.iter().all(|&p| (0.45..0.55).contains(&p)),
        "正弦波峰值应约 0.5：{peaks:?}"
    );
    assert!(waveform(&a, false, 0, || false).is_err());
    assert!(waveform(&a, false, 65_537, || false).is_err());
    assert!(waveform(&a, false, 50, || true).unwrap().is_empty());

    // export_range 无 edit 走普通选区解码导出
    let range_wav = tmp.path().join("range.wav");
    export_range(&a, false, &range_wav, AudioFormat::Wav, 0.25..0.75, || {
        false
    })
    .unwrap();
    assert!(
        (wav_seconds(&range_wav) - 0.75).abs() < 1e-4,
        "1.5s 的 0.25..0.75 应为 0.75s"
    );

    // export_range 带 Excerpt::with_edit 走 EditDoc 导出
    let mut doc = EditDoc::full();
    doc.gain_db = 6.0;
    let edit_wav = tmp.path().join("with_edit.wav");
    export_range(
        &a,
        false,
        &edit_wav,
        AudioFormat::Wav,
        Excerpt::with_edit(doc, Some(0.0..1.0)),
        || false,
    )
    .unwrap();
    assert!((wav_seconds(&edit_wav) - 1.5).abs() < 0.03);

    // merge_files 合并两段 1.5s WAV -> 总时长约 3s（含衔接交叉淡化），且少于 2 段报错
    let merged = tmp.path().join("merged.wav");
    merge_files(
        &[(a.clone(), false), (b, false)],
        &merged,
        AudioFormat::Wav,
        0,
        || false,
    )
    .unwrap();
    let merged_secs = wav_seconds(&merged);
    assert!(
        (merged_secs - 3.0).abs() < 0.05,
        "合并后时长应约 3s，实际 {merged_secs}"
    );

    let one_only = tmp.path().join("one.wav");
    assert!(merge_files(&[(a, false)], &one_only, AudioFormat::Wav, 0, || false).is_err());
    assert!(!one_only.exists());
}
