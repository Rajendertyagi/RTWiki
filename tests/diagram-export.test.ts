import { describe, expect, it } from 'bun:test'
import { svgIntrinsicSize } from '../src/web/features/rich-editor/blocks/diagram-export.js'

/**
 * The intrinsic-size derivation Download PNG rasterizes at.
 *
 * Mirrors the sanitizer's rule (`svg-sanitize.ts`): a valid `viewBox` is the
 * natural size. The cases that matter are the ones the sanitizer leaves
 * behind — numeric width/height with no viewBox, a percentage width (not a
 * size), and no size at all (the Mermaid `info` template) — because a raster
 * needs some size and silently using the wrong one would export a stretched
 * or empty picture.
 */
describe('svgIntrinsicSize', () => {
  it('takes the size from a valid viewBox', () => {
    expect(
      svgIntrinsicSize('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 196 168"></svg>')
    ).toEqual({ width: 196, height: 168 })
  })

  it('rounds fractional viewBox dimensions', () => {
    expect(svgIntrinsicSize('<svg viewBox="0 0 196.4 167.6"></svg>')).toEqual({
      width: 196,
      height: 168
    })
  })

  it('falls back to numeric width/height without a viewBox', () => {
    expect(svgIntrinsicSize('<svg width="640" height="480"></svg>')).toEqual({
      width: 640,
      height: 480
    })
  })

  it('does not read a percentage width as a size', () => {
    expect(svgIntrinsicSize('<svg width="100%" height="150"></svg>')).toEqual({
      width: 800,
      height: 600
    })
  })

  it('falls back when there is no usable size at all', () => {
    expect(svgIntrinsicSize('<svg></svg>')).toEqual({ width: 800, height: 600 })
    expect(svgIntrinsicSize('<svg viewBox="0 0 0 0"></svg>')).toEqual({ width: 800, height: 600 })
    expect(svgIntrinsicSize('<svg viewBox="bogus"></svg>')).toEqual({ width: 800, height: 600 })
  })

  it('prefers the viewBox over width/height attributes', () => {
    // The sanitizer writes viewBox-derived width/height onto the root, so
    // the two agree in practice; where they disagree the viewBox is the
    // geometry the drawing was laid out in.
    expect(svgIntrinsicSize('<svg width="10" height="10" viewBox="0 0 300 200"></svg>')).toEqual({
      width: 300,
      height: 200
    })
  })
})
