//! Joins clips into one, which encodes them again because they can differ in every respect.

use std::path::{Path, PathBuf};

use ffmpeg_next::ffi;
use ffmpeg_next::format::context::Input;
use retrace_core::{ContainerFormat, RetraceError};

use crate::audio_downmix::pipeline::StereoAacDownmixer;
use crate::ff::{
    AvPacketGuard, av_err, container_format_name, init_ffmpeg, probe_duration_us, rescale_to_us,
    write_header_for_container,
};
use crate::reencode::{Source, VideoReencoder};
use crate::{TempFileGuard, TrimProgress, paths_refer_to_same_file};

const AUDIO_KBPS: u32 = 192;

/// An open clip.
struct Part {
    ictx: Input,
    video: usize,
    audio: Vec<usize>,
    start_us: i64,
    end_us: i64,
}

impl Part {
    fn open(path: &Path) -> Result<Self, RetraceError> {
        let failed = |code, what: &str| av_err(code, &format!("{what} '{}'", path.display()));
        let mut ictx =
            ffmpeg_next::format::input(path).map_err(|e| failed(e.into(), "failed to open"))?;
        let video = ictx.streams().best(ffmpeg_next::media::Type::Video);
        let video = video.map(|stream| stream.index()).ok_or_else(|| {
            RetraceError::Media(format!("clip '{}' has no video", path.display()))
        })?;
        let audio = ictx
            .streams()
            .filter(|stream| stream.parameters().medium() == ffmpeg_next::media::Type::Audio)
            .map(|stream| stream.index())
            .collect();
        let duration_us = probe_duration_us(&mut ictx, video);
        if duration_us <= 0 {
            return Err(RetraceError::Media(format!(
                "clip '{}' has no length",
                path.display()
            )));
        }
        // Finding out the length may have read the file.
        let rc = unsafe { ffi::av_seek_frame(ictx.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BACKWARD) };
        if rc < 0 {
            return Err(failed(rc, "failed to go to the start of"));
        }
        let start_us = match unsafe { (*ictx.as_ptr()).start_time } {
            ffi::AV_NOPTS_VALUE => 0,
            start => start.max(0),
        };
        Ok(Self {
            ictx,
            video,
            audio,
            start_us,
            end_us: start_us + duration_us,
        })
    }

    fn duration_us(&self) -> i64 {
        self.end_us - self.start_us
    }

    /// Where the clip stands in the output.
    fn at(&self, offset_us: i64) -> Source<'_> {
        Source {
            ictx: &self.ictx,
            stream: self.video,
            range_us: (self.start_us, self.end_us),
            offset_us,
        }
    }

    /// Pixels in a second.
    fn detail(&self) -> f64 {
        unsafe {
            let stream = *(*self.ictx.as_ptr()).streams.add(self.video);
            let par = (*stream).codecpar;
            let rate = (*stream).avg_frame_rate;
            let fps = f64::from(rate.num) / f64::from(rate.den.max(1));
            f64::from((*par).width) * f64::from((*par).height) * fps.max(1.0)
        }
    }
}

/// Writes `clips` one after the other to `dest`, an MP4. The most detailed one decides the size of
/// the picture, and the others are fitted into it. All audio tracks of a clip become one. A stopped
/// join leaves no file.
pub fn join_clips(
    clips: &[PathBuf],
    dest: &Path,
    progress: &TrimProgress,
) -> Result<(), RetraceError> {
    init_ffmpeg()?;
    if clips.len() < 2 {
        return Err(RetraceError::InvalidArgument(
            "joining takes at least two clips".into(),
        ));
    }
    let mut parts = Vec::with_capacity(clips.len());
    for clip in clips {
        // Opening comes first, because it tells apart why a file cannot be read.
        parts.push(Part::open(clip)?);
        if paths_refer_to_same_file(clip, dest)? {
            return Err(RetraceError::InvalidArgument(
                "a clip cannot be joined into itself".into(),
            ));
        }
    }
    let total_us = parts.iter().map(Part::duration_us).sum();

    let container = ContainerFormat::Fmp4;
    let guard = TempFileGuard::new(dest)?;
    {
        let format = container_format_name(container);
        let mut octx = ffmpeg_next::format::output_as(guard.tmp_path(), format).map_err(|e| {
            av_err(
                e.into(),
                &format!("failed to open '{}'", guard.tmp_path().display()),
            )
        })?;
        let model = parts
            .iter()
            .max_by(|a, b| a.detail().total_cmp(&b.detail()))
            .expect("there are at least two");
        let mut video = VideoReencoder::new(model.at(0), None, &mut octx)?;
        let mut audio = match parts.iter().find(|part| !part.audio.is_empty()) {
            Some(part) => Some(StereoAacDownmixer::new(
                &part.ictx,
                &part.audio,
                AUDIO_KBPS,
                &mut octx,
                "Stereo Mix",
            )?),
            None => None,
        };
        write_header_for_container(&mut octx, container)?;
        let time_base = unsafe { (*(*(*octx.as_ptr()).streams.add(0))).time_base };
        video.bind_output_time_base(time_base);
        if let Some(audio) = &mut audio {
            audio.bind_output_time_base(&octx);
        }

        let mut packet = AvPacketGuard::alloc()?;
        let mut offset_us = 0;
        for part in &mut parts {
            video.start_source(part.at(offset_us))?;
            if let Some(audio) = &mut audio {
                let origin_us = part.start_us - offset_us;
                audio.start_source(&part.ictx, &part.audio, origin_us, part.end_us)?;
            }
            loop {
                if progress.is_cancelled() {
                    return Err(RetraceError::Cancelled);
                }
                packet.unref();
                let rc = unsafe { ffi::av_read_frame(part.ictx.as_mut_ptr(), packet.as_mut_ptr()) };
                if rc == ffi::AVERROR_EOF {
                    break;
                }
                if rc < 0 {
                    return Err(av_err(rc, "av_read_frame(join)"));
                }
                let (stream, dts) = unsafe {
                    let packet = packet.as_mut_ptr();
                    ((*packet).stream_index as usize, (*packet).dts)
                };
                if stream == part.video {
                    if dts != ffi::AV_NOPTS_VALUE {
                        let time_base =
                            unsafe { (*(*(*part.ictx.as_ptr()).streams.add(stream))).time_base };
                        let at_us = offset_us + rescale_to_us(dts, time_base) - part.start_us;
                        progress.reach(at_us, 0, total_us);
                    }
                    video.push(&mut packet, &mut octx)?;
                } else if let Some(audio) = &mut audio {
                    unsafe { audio.push_packet(stream, packet.as_mut_ptr(), &mut octx)? };
                }
            }
            video.end_source(&mut octx)?;
            if let Some(audio) = &mut audio {
                audio.end_source(&mut octx)?;
            }
            offset_us += part.duration_us();
        }
        video.finish(&mut octx)?;
        if let Some(audio) = audio {
            audio.finish(&mut octx)?;
        }
        if video.frames() == 0 {
            return Err(RetraceError::Media("the clips have no pictures".into()));
        }
        let rc = unsafe { ffi::av_write_trailer(octx.as_mut_ptr()) };
        if rc < 0 {
            return Err(av_err(rc, "av_write_trailer(join)"));
        }
    }
    drop(parts);
    if progress.is_cancelled() {
        return Err(RetraceError::Cancelled);
    }
    guard.flush_to_disk();
    guard.commit()?;
    progress.reach(1, 0, 1);
    Ok(())
}
