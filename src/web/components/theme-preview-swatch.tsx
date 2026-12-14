import type { CSSProperties } from 'react'
import { type AppTheme, resolvePrimaryFilledHex, resolveThemeSurfaces } from '../theme/tokens.js'
import classes from './theme-preview-swatch.module.css'

export interface ThemePreviewSwatchProps {
  definition: AppTheme['definition']
  scheme: 'light' | 'dark'
  label: string
}

export function ThemePreviewSwatch({
  definition,
  scheme,
  label
}: ThemePreviewSwatchProps): JSX.Element {
  const surfaces = resolveThemeSurfaces(definition)[scheme]
  const accent = resolvePrimaryFilledHex(definition, scheme)
  return (
    <span
      className={classes.root}
      style={
        {
          '--swatch-rail': surfaces.rail,
          '--swatch-chrome': surfaces.chrome,
          '--swatch-canvas': surfaces.canvas,
          '--swatch-accent': accent
        } as CSSProperties
      }
    >
      <span className={classes.preview} aria-hidden="true">
        <span className={classes.bandRail} data-swatch-band="rail" />
        <span className={classes.bandChrome} data-swatch-band="chrome" />
        <span className={classes.bandCanvas} data-swatch-band="canvas">
          <span className={classes.accentDot} data-swatch-accent="true" />
        </span>
      </span>
      <span className={classes.label}>{label}</span>
    </span>
  )
}
