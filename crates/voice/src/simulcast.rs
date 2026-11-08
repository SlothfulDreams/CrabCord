//! Simulcast: a camera is sent as a full layer and a half-size one, and the
//! voice server forwards whichever each viewer asks for. Go Live streams
//! send a single screen layer.

use serde_json::{Value, json};

/// How big and smooth our video is sent: the largest frame, the frame
/// rate, and the full layer's bitrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoQuality {
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

impl Default for VideoQuality {
    /// 720p at 30 frames a second, what calls send.
    fn default() -> Self {
        Self::new(1280, 720, 30)
    }
}

impl VideoQuality {
    /// A quality with a bitrate to suit its size and frame rate, from
    /// 2.5 Mbps for 720p30 up to 8 Mbps.
    pub fn new(max_width: u32, max_height: u32, fps: u32) -> Self {
        let pixels_per_second = u64::from(max_width) * u64::from(max_height) * u64::from(fps);
        let bitrate = (pixels_per_second * 9 / 100).clamp(500_000, 8_000_000) as u32;
        Self {
            max_width,
            max_height,
            fps,
            bitrate,
        }
    }
}

const HALF_BITRATE: u32 = 600_000;

/// One video layer we send, with the SSRCs the voice server assigned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub rid: &'static str,
    pub quality: u8,
    pub ssrc: u32,
    pub rtx_ssrc: u32,
    /// The frame is shrunk by this factor before encoding.
    pub scale: u32,
    pub bitrate: u32,
    pub max_size: (u32, u32),
    pub fps: u32,
}

/// The layers offered in Identify: `(rid, quality, scale)`.
fn offered(go_live: bool) -> &'static [(&'static str, u8, u32)] {
    if go_live {
        &[("100", 100, 1)]
    } else {
        &[("100", 100, 1), ("50", 50, 2)]
    }
}

/// Go Live streams send a screen; calls send a camera or screen as video.
fn media_type(go_live: bool) -> &'static str {
    if go_live { "screen" } else { "video" }
}

/// The `streams` field of Identify.
pub fn identify_streams(go_live: bool) -> Value {
    offered(go_live)
        .iter()
        .map(|(rid, quality, ..)| {
            json!({ "type": media_type(go_live), "rid": rid, "quality": quality })
        })
        .collect()
}

/// Pairs each offered layer with the SSRCs Ready assigned it. A layer Ready
/// left out falls back to the SSRCs after the audio one, as older servers
/// gave out.
pub fn assigned(
    ready: &Value,
    go_live: bool,
    audio_ssrc: u32,
    quality: VideoQuality,
) -> Vec<Layer> {
    let streams = ready["streams"].as_array().map_or(&[][..], Vec::as_slice);
    offered(go_live)
        .iter()
        .enumerate()
        .map(|(index, &(rid, layer_quality, scale))| {
            let stream = streams.iter().find(|s| s["rid"] == rid);
            let fallback = audio_ssrc.wrapping_add(1 + 2 * index as u32);
            let ssrc = stream
                .and_then(|s| s["ssrc"].as_u64())
                .map_or(fallback, |s| s as u32);
            let rtx_ssrc = stream
                .and_then(|s| s["rtx_ssrc"].as_u64())
                .map_or(ssrc.wrapping_add(1), |s| s as u32);
            Layer {
                rid,
                quality: layer_quality,
                ssrc,
                rtx_ssrc,
                scale,
                bitrate: if scale == 1 {
                    quality.bitrate
                } else {
                    HALF_BITRATE
                },
                max_size: (quality.max_width / scale, quality.max_height / scale),
                fps: quality.fps,
            }
        })
        .collect()
}

/// Opcode 12: which of our layers are being sent.
pub fn video_payload(audio_ssrc: u32, layers: &[Layer], active: bool, go_live: bool) -> Value {
    let primary = layers.first();
    let streams: Vec<Value> = layers
        .iter()
        .map(|layer| {
            let (width, height) = layer.max_size;
            json!({
                "type": media_type(go_live),
                "rid": layer.rid,
                "ssrc": layer.ssrc,
                "active": active,
                "quality": layer.quality,
                "rtx_ssrc": layer.rtx_ssrc,
                "max_bitrate": layer.bitrate,
                "max_framerate": layer.fps,
                "max_resolution": { "type": "fixed", "width": width, "height": height },
            })
        })
        .collect();
    json!({
        "audio_ssrc": audio_ssrc,
        "video_ssrc": primary.filter(|_| active).map_or(0, |l| l.ssrc),
        "rtx_ssrc": primary.filter(|_| active).map_or(0, |l| l.rtx_ssrc),
        "streams": streams,
    })
}

/// Which of our layers the voice server wants, from its Media Sink Wants:
/// a quality per SSRC, with `any` for the rest. Missing means wanted.
pub fn wanted(wants: &Value, layers: &[Layer]) -> Vec<bool> {
    let any = wants["any"].as_u64();
    layers
        .iter()
        .map(|layer| {
            wants[layer.ssrc.to_string()]
                .as_u64()
                .or(any)
                .is_none_or(|quality| quality > 0)
        })
        .collect()
}

/// Opcode 15 from us: the best layer of every video.
pub fn receive_wants() -> Value {
    json!({ "any": 100 })
}

/// Every video SSRC a remote user's Video payload names, for active layers.
pub fn remote_ssrcs(video: &Value) -> Vec<u32> {
    let mut ssrcs: Vec<u32> = video["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["active"].as_bool().unwrap_or(true))
        .filter_map(|s| s["ssrc"].as_u64())
        .map(|s| s as u32)
        .collect();
    let primary = video["video_ssrc"].as_u64().unwrap_or(0) as u32;
    if ssrcs.is_empty() && primary != 0 && video["streams"].as_array().is_none() {
        ssrcs.push(primary);
    }
    ssrcs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Value {
        json!({
            "ssrc": 10,
            "streams": [
                { "rid": "50", "ssrc": 13, "rtx_ssrc": 14 },
                { "rid": "100", "ssrc": 11, "rtx_ssrc": 12 },
            ],
        })
    }

    #[test]
    fn cameras_offer_two_layers_and_streams_one_screen() {
        assert_eq!(
            (identify_streams(false), identify_streams(true)),
            (
                json!([
                    { "type": "video", "rid": "100", "quality": 100 },
                    { "type": "video", "rid": "50", "quality": 50 },
                ]),
                json!([{ "type": "screen", "rid": "100", "quality": 100 }]),
            )
        );
    }

    #[test]
    fn layers_take_the_ssrcs_ready_assigned_by_rid() {
        let layers = assigned(&ready(), false, 10, VideoQuality::default());
        let ssrcs: Vec<_> = layers.iter().map(|l| (l.rid, l.ssrc, l.rtx_ssrc)).collect();
        assert_eq!(ssrcs, [("100", 11, 12), ("50", 13, 14)]);
    }

    #[test]
    fn layers_missing_from_ready_follow_the_audio_ssrc() {
        let layers = assigned(&json!({ "ssrc": 10 }), false, 10, VideoQuality::default());
        let ssrcs: Vec<_> = layers.iter().map(|l| (l.ssrc, l.rtx_ssrc)).collect();
        assert_eq!(ssrcs, [(11, 12), (13, 14)]);
    }

    #[test]
    fn video_payload_lists_every_layer_and_clears_when_inactive() {
        let layers = assigned(&ready(), false, 10, VideoQuality::default());
        let on = video_payload(10, &layers, true, false);
        let off = video_payload(10, &layers, false, false);
        assert_eq!(
            (
                on["video_ssrc"].clone(),
                on["streams"][1]["max_resolution"]["width"].clone(),
                off["video_ssrc"].clone(),
                off["streams"][0]["active"].clone(),
            ),
            (json!(11), json!(640), json!(0), json!(false))
        );
    }

    #[test]
    fn wants_turn_off_only_the_layers_asked_at_zero() {
        let layers = assigned(&ready(), false, 10, VideoQuality::default());
        assert_eq!(
            (
                wanted(&json!({ "11": 0, "any": 100 }), &layers),
                wanted(&json!({ "any": 0, "13": 50 }), &layers),
                wanted(&json!({}), &layers),
            ),
            (vec![false, true], vec![false, true], vec![true, true])
        );
    }

    #[test]
    fn remote_ssrcs_cover_each_active_layer() {
        let video = json!({
            "video_ssrc": 20,
            "streams": [
                { "ssrc": 20, "active": true },
                { "ssrc": 22, "active": true },
                { "ssrc": 24, "active": false },
            ],
        });
        assert_eq!(
            (
                remote_ssrcs(&video),
                remote_ssrcs(&json!({ "video_ssrc": 30 })),
                remote_ssrcs(&json!({ "video_ssrc": 30, "streams": [] })),
            ),
            (vec![20, 22], vec![30], vec![])
        );
    }
}
