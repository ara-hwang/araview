# Product

## Platform

desktop (Windows 11 x64; Rust + GPUI)

## Users

Primary: Windows 11 (x64) desktop users viewing local images. Core job is fast photo/image inspection: open a file, move through a folder, zoom and fit. Secondary job is comic reading (CBZ archives, multi-page spreads, vertical webtoon scroll), including right-to-left reading. Interface languages: Korean and English. Users operate keyboard-first (arrow/page navigation, fullscreen) with mouse/touchpad for zoom and pan.

## Product Purpose

A lightweight offline image and comic viewer for the desktop. It exists so opening any local image or comic is instant and stays out of the way: no library import, no account, no network. Success means a double-clicked file renders immediately, folder/archive navigation never stalls, and reading modes match the material (single page, spreads, webtoon).

## Positioning

A neighboring viewer cannot truthfully copy this combination: genuinely offline desktop viewer with first-class comic reading (CBZ archives plus single, left-to-right, right-to-left, and webtoon view modes) and a path-based rendering pipeline that keeps large images and archives responsive, including HEIC/HEIF/PSD via JPEG sidecar transcode.

## Operating Context

Local-filesystem workflows only: file picker, drag-and-drop of files or folders, and OS file-association launch (the path arrives as a CLI argument; the app opens it through the same path as the file picker). Frameless app window with a custom titlebar/toolbar; window state persists across launches. Viewer chrome auto-hides during reading. Fullscreen is a presentation context. Settings (viewer preferences, recent files) persist locally in a settings.json file. Supported inputs: png, apng, jpg, jpeg, jpe, jfif, gif, bmp, webp, svg, ico, avif, tif, tiff, jxl, heic, heif, psd/tga/dds/exr/qoi/hdr/pnm/pam/ppm/pgm/pbm (read-only preview), camera RAW (cr2, cr3, nef, nrw, arw, dng, orf, rw2, pef, srw, raf, mrw, sr2, srf, rwl, 3fr, kdc, dcr, iiq; embedded preview, rawler fallback), cbz, zip. Animated GIF, APNG, WebP, AVIF, and JXL images play in the viewer. Videos (mp4, m4v, mov, mkv, webm, avi, wmv, asf, mpg, mpeg, ts, m2ts, mts, 3gp, 3g2) are listed with the images in a folder and play in single view through Windows Media Foundation; codecs come from the installed Windows video extensions. Videos can be associated with the app like images, and playback resumes from the last position unless turned off in Settings. The only network use is update checks: one silent automatic check shortly after startup (on by default, opt-out in Settings, notifies only when a new version exists) plus an explicit manual check (Settings or command palette); there is no periodic background polling.

## Capabilities and Constraints

Confirmed capabilities: zoom, fit-to-width/height/screen, pan, rotate, flip; selectable smooth or pixel-preserving image scaling (automatic mode preserves pixels at 2x zoom and above), also switchable from the right-click menu; previous/next navigation, index jump, thumbnail strip/grid, optional loop navigation; multi-page view modes (single, left-to-right, right-to-left, webtoon) with page boundaries, fit-width, reading position, and thumbnail jumps; animated image playback (GIF, APNG, WebP, AVIF, JXL); video playback with seek bar, volume and mute, playback speed, loop, frame step, frame copy, audio track choice, and sidecar subtitles (SRT, WebVTT, SAMI, with sync offset); CBZ/ZIP ComicInfo.xml metadata and cover-alone dual paging; EXIF panel; fullscreen; copy image to clipboard as PNG; recent files; optional display resolution cap (4K/FHD) for very large images; temporary or persistent derived-image cache with usage stats and cache management; Korean/English UI.

Constraints: Windows 11 x64 only. Offline by design. File associations and PSD Explorer thumbnails are Windows shell features: associations can only open the Windows per-extension default-app picker (silent UserChoice registry writes are not possible). In-app update installs are Windows-only. HEIC/HEIF/PSD/TGA/DDS/EXR/QOI and camera RAW render through JPEG sidecars, and the display resolution cap adds a downscaled copy for display; RAW uses the embedded JPEG preview and falls back to rawler (preview, thumbnail, then sensor development) when no preview exists. The original file is never modified. Derived-image cache is local and can be temporary or persistent, with the persistent cache stored under the per-user application cache directory and managed from Settings. Backend responses carry file metadata (`file_path`, `source_path`, `mime_type`, `file_name`, `file_size`, `width`, `height`) plus directory, thumbnail, archive, EXIF, comic metadata, cache, and file-operation payloads; no base64 payloads. ComicInfo metadata is CBZ/ZIP only; the app reads it and writes cover page types (FrontCover) back to ComicInfo.xml. Undecided: any cloud or sharing features (out of scope unless explicitly requested).

## Brand Commitments

Name: AraView (Korean: 아라뷰). The technical identifiers stay lowercase (`araview`): npm package, Rust crate, and bundle identifier `com.araview.viewer`. App icon confirmed: obangsaek 2x2 grid with light/dark variants (see `DESIGN.md` App Icon). No other logo, color, voice, or visual assets confirmed; future work must not invent brand claims, testimonials, statistics, or compliance statements.

## Evidence on Hand

No marketing content, testimonials, benchmarks, or press. Real content is the user's own local files; empty states must reflect that (open a file or folder) rather than fabricated samples. Absences future work must not fabricate: user counts, performance claims, reviews.

## Product Principles

1. The image is the interface; chrome defers to content.
2. Keyboard-complete: every viewing and reading action is reachable without a pointer.
3. Offline and instant: no network, no library, no waiting.
4. Reading mode follows the material: single, spread, or webtoon per content, not per habit.
5. Honest states: empty, loading, and error views describe the real filesystem situation.

## Accessibility & Inclusion

Keyboard operability is a product requirement: all viewer controls, navigation, dialogs, and the custom titlebar must be reachable and operable by keyboard with visible focus. Text must meet WCAG AA contrast in both light and dark viewer themes. No additional product-specific accessibility standard confirmed.
