# Adjustments: what is asked for, and what it costs

Requested: in-app photo modification — lightness and darkness, elimination, and the
standard adjustments a photographer expects.

That is three features wearing one name, with costs two orders of magnitude apart. This
document records the scope, the wall, and the order worth building them in.

## The split

| | Feature | What it means | Rough cost | Depends on |
|---|---|---|---|---|
| A | **Camera-side look** | Drive the camera's own exposure compensation, white balance, Creative Look and picture profile while tethered. The camera renders the file; we never touch pixels | days | M2 (property write), already understood |
| B | **Preview adjustments** | Sliders in the app, non-destructive, applied to a rendered image. For choosing and showing, not for delivery | weeks | a full-size rendered image — see below |
| C | **RAW development** | Decode ARW, demosaic, camera matrix, tone curve, colour management, lens correction | years | a raw engine |

## The wall: there is no cheap RAW

An `.ARW` is sensor data with a colour matrix, not a picture. Turning it into an image
means demosaicing, applying the camera's colour profile, choosing a white balance,
curves, gamma, lens corrections, and noise handling. That pipeline is the entire reason
darktable, RawTherapee and Adobe Camera Raw exist, and each is a large, long-lived
project with colour scientists behind it.

**We are not going to build one, and we should not try.** Anything we produced in a
reasonable time would be worse than the software the photographer already owns.

So adjustments in this app operate on a **rendered** image, and the RAW goes to the
photographer's editor for final work. That is not a limitation to apologise for; it is
how a tethering tool should behave.

### Where a rendered image comes from

| Option | Quality | Cost | Note |
|---|---|---|---|
| **Ask the camera for RAW+JPEG** | Full-size, camera-rendered, exactly what the photographer expects | free — a camera setting, plus the JPEG transfer | Recommended. The JPEG is a first-class preview and a perfectly good adjustment substrate |
| Extract the JPEG preview inside the ARW | Variable, often smaller than the frame | small — a TIFF/EXIF parse | Good fallback when the camera is set to RAW only |
| Render with libraw through FFI | Basic; will not match Lightroom | medium | Only if B needs to work from RAW alone |

The first row is a real advantage of tethering: we can ask the camera for both files, so
the app gets a full-resolution, correctly rendered image without designing a raw
pipeline.

## Non-destructive, without exception

The captured file is evidence. Rules, and they are not negotiable:

1. **Never write over a capture.** Not for adjustments, not for rotation, not for
   metadata.
2. **Adjustments live in a sidecar** beside the file — **XMP**, because Lightroom and
   Capture One read it, which turns our edits into a head start rather than a silo.
3. **Exports write new files**, and record what produced them.
4. **The app can always forget**: delete the sidecar and the original is untouched.
5. Nothing is rendered until it is exported. Sliders change numbers, not pixels.

## The standard list

Recorded so the scope is unambiguous, and in rough order of how much photographers
would miss them:

| Group | Controls |
|---|---|
| Exposure | exposure, brightness, contrast, highlights, shadows, whites, blacks |
| Colour | white balance temperature and tint, camera presets, saturation, vibrance, HSL mixer |
| Tone | curve, levels, histogram readout, black and white point |
| Detail | clarity, texture, sharpening, **noise reduction** |
| Geometry | crop, rotate, straighten, aspect ratios, lens corrections |
| Local | spot and blemish removal |
| Workflow | presets, copy and paste settings, batch apply, before and after, undo and redo |
| Output | export to JPEG or TIFF at a chosen size and quality, with a filename rule |

## Performance

A 33 MP image is about 130 MB in memory decoded. Real-time slider feedback therefore
needs the GPU: `egui` can host a shader through `wgpu`, and the adjustments themselves
are a handful of uniforms — cheap once the pixels are on the card. Export can be CPU
work, tiled, and is allowed to be slower than the preview.

The preview should almost certainly be a downscaled copy of the rendered image, with
full resolution only for export. That is what every editor does, for the same reason.

## The honest product view

Photographers already own Lightroom or Capture One, and a tethering tool that competes
on editing will lose to them. What a tethering tool can be better at is **getting the
file right in the first place** and **handing it over cleanly**:

- Feature A gets the camera to produce a better file, which is worth more than any
  slider.
- Sidecar XMP means our adjustments arrive in their editor already applied.
- A hot folder means the file is simply there when they look.

Feature B earns its place for **choosing and showing**: picking the keeper, showing a
client, checking focus and exposure on a big screen. That is a real job, and it is
weeks rather than years.

## Order worth building

1. **A. Camera-side look controls.** Small, immediately useful, and it improves every
   file rather than adding a second place to edit.
2. **Sidecar and hand-off.** XMP writing plus a hot folder. Cheap, and it makes the
   app fit into a real workflow instead of sitting beside one.
3. **B. Preview adjustments**, on the rendered image, non-destructive, from the
   standard list above.
4. **Export** at chosen size and quality, with the adjustments baked in.
5. Everything else, including local removal and lens corrections.

## Open questions

- **RAW or rendered?** Feature B is weeks on a rendered image and years on RAW. The
  recommendation is rendered, from RAW+JPEG.
- **What does "elimination" mean?** Noise and dust removal is ordinary. *Object*
  removal — erasing something from the picture and filling the gap — is a different
  order of thing: inpainting models, GPU, and a model file to ship. Both are recorded
  above; they are not the same feature.
- **Who is the adjustment for?** Review-grade and client-facing previews are one
  feature. Replacing the photographer's editor is another, and this project should
  decline it explicitly.
