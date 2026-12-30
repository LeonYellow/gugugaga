/** Crisp Lucide-style inline SVG icon set covering all SF Symbols used by GuguGaga. */

const P = (d: string, fill = false): string =>
  fill
    ? `<svg viewBox="0 0 24 24" fill="currentColor" stroke="none">${d}</svg>`
    : `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`

const ICONS: Record<string, string> = {
  // Arrows & navigation
  'arrow.clockwise': P('<path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/>'),
  'arrow.counterclockwise': P('<path d="M3 12a9 9 0 1 0 2.64-6.36"/><path d="M3 3v6h6"/>'),
  'arrow.down': P('<path d="M12 5v14"/><path d="m19 12-7 7-7-7"/>'),
  'arrow.down.circle': P(
    '<circle cx="12" cy="12" r="9"/><path d="M12 8v8"/><path d="m8.5 12.5 3.5 3.5 3.5-3.5"/>'
  ),
  'arrow.down.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="M12 7v8m0 0-3.5-3.5M12 15l3.5-3.5" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
    true
  ),
  'arrow.left': P('<path d="M19 12H5"/><path d="m12 19-7-7 7-7"/>'),
  'arrow.right': P('<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>'),
  'arrow.right.arrow.left': P(
    '<path d="m17 4 4 4-4 4"/><path d="M21 8H7"/><path d="m7 20-4-4 4-4"/><path d="M3 16h14"/>'
  ),
  'arrow.right.circle': P(
    '<circle cx="12" cy="12" r="9"/><path d="M8 12h8"/><path d="m12.5 8.5 3.5 3.5-3.5 3.5"/>'
  ),
  'arrow.right.square': P(
    '<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M8 12h8"/><path d="m12.5 8.5 3.5 3.5-3.5 3.5"/>'
  ),
  'arrow.right.to.line': P('<path d="M19 5v14"/><path d="M4 12h11"/><path d="m11 8 4 4-4 4"/>'),
  'arrow.triangle.branch': P(
    '<circle cx="6" cy="6" r="2.5"/><circle cx="18" cy="6" r="2.5"/><circle cx="6" cy="18" r="2.5"/><path d="M6 8.5v7"/><path d="M18 8.5a6.5 6.5 0 0 1-6.5 6.5H6"/>'
  ),
  'arrow.triangle.pull': P(
    '<circle cx="6" cy="6" r="2.5"/><circle cx="18" cy="18" r="2.5"/><circle cx="6" cy="18" r="2.5"/><path d="M6 8.5v7"/><path d="M13 6h2.5A2.5 2.5 0 0 1 18 8.5v7"/><path d="m15 4-2 2 2 2"/>'
  ),
  'arrow.turn.down.left': P('<path d="M19 5v6a3 3 0 0 1-3 3H5"/><path d="m9 10-4 4 4 4"/>'),
  'arrow.turn.down.right': P('<path d="M5 5v6a3 3 0 0 0 3 3h11"/><path d="m15 10 4 4-4 4"/>'),
  'arrow.turn.up.right': P('<path d="M5 19v-6a3 3 0 0 1 3-3h11"/><path d="m15 6 4 4-4 4"/>'),
  'arrow.up': P('<path d="M12 19V5"/><path d="m5 12 7-7 7 7"/>'),
  'arrow.up.arrow.down': P('<path d="m7 15 5 5 5-5"/><path d="m7 9 5-5 5 5"/>'),
  'arrow.up.circle': P(
    '<circle cx="12" cy="12" r="9"/><path d="M12 16V8"/><path d="m8.5 11.5 3.5-3.5 3.5 3.5"/>'
  ),
  'arrow.up.forward.app': P(
    '<rect x="3" y="3" width="18" height="18" rx="4"/><path d="M9 15 15 9"/><path d="M10 9h5v5"/>'
  ),
  'arrow.up.left': P('<path d="M17 17 7 7"/><path d="M7 15V7h8"/>'),
  'arrow.up.right': P('<path d="M7 17 17 7"/><path d="M9 7h8v8"/>'),
  'arrow.up.right.square': P(
    '<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>'
  ),
  'arrow.uturn.backward': P('<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>'),
  'arrowshape.turn.up.left': P('<path d="M9 14 4 9l5-5v3h6a5 5 0 0 1 5 5v4a7 7 0 0 0-7-5H9z"/>'),
  'chevron.down': P('<path d="m6 9 6 6 6-6"/>'),
  'chevron.left': P('<path d="m15 18-6-6 6-6"/>'),
  'chevron.right': P('<path d="m9 18 6-6-6-6"/>'),
  'chevron.up': P('<path d="m18 15-6-6-6 6"/>'),
  'chevron.left.forwardslash.chevron.right': P(
    '<path d="m8 8-4 4 4 4"/><path d="m16 8 4 4-4 4"/><path d="m14 4-4 16"/>'
  ),
  // Basic controls & status
  plus: P('<path d="M12 5v14"/><path d="M5 12h14"/>'),
  'plus.circle': P('<circle cx="12" cy="12" r="9"/><path d="M12 8v8"/><path d="M8 12h8"/>'),
  'plus.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="M12 8v8M8 12h8" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round"/>',
    true
  ),
  'plus.forwardslash.minus': P('<path d="M5 7h6M8 4v6M13 17h6M16 5 8 19"/>'),
  'plus.magnifyingglass': P(
    '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/><path d="M11 8v6M8 11h6"/>'
  ),
  'plus.rectangle': P(
    '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M12 9v6M9 12h6"/>'
  ),
  'plus.square': P('<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M12 8v8M8 12h8"/>'),
  'plus.square.on.square': P(
    '<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M14.5 11.5v6M11.5 14.5h6"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/>'
  ),
  minus: P('<path d="M5 12h14"/>'),
  'minus.circle': P('<circle cx="12" cy="12" r="9"/><path d="M8 12h8"/>'),
  'minus.magnifyingglass': P(
    '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/><path d="M8 11h6"/>'
  ),
  xmark: P('<path d="M18 6 6 18"/><path d="m6 6 12 12"/>'),
  'xmark.circle': P('<circle cx="12" cy="12" r="9"/><path d="m15 9-6 6M9 9l6 6"/>'),
  'xmark.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6M9 9l6 6" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round"/>',
    true
  ),
  checkmark: P('<path d="M20 6 9 17l-5-5"/>'),
  'checkmark.circle': P('<circle cx="12" cy="12" r="9"/><path d="m8.5 12.5 2.5 2.5 4.5-5"/>'),
  'checkmark.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="m8.5 12.5 2.5 2.5 4.5-5" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
    true
  ),
  'checkmark.square.fill': P(
    '<rect x="3" y="3" width="18" height="18" rx="4"/><path d="m8 12.5 2.8 2.8 5.2-6" stroke="#000" stroke-width="2.1" fill="none" stroke-linecap="round" stroke-linejoin="round"/>',
    true
  ),
  circle: P('<circle cx="12" cy="12" r="8"/>'),
  'circle.badge': P(
    '<circle cx="12" cy="12" r="8"/><circle cx="18" cy="6" r="3" fill="currentColor"/>'
  ),
  'circle.fill': P('<circle cx="12" cy="12" r="7"/>', true),
  'circle.slash': P('<circle cx="12" cy="12" r="9"/><path d="m5.6 5.6 12.8 12.8"/>'),
  'smallcircle.filled.circle': P(
    '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="4" fill="currentColor"/>'
  ),
  'diamond.fill': P('<path d="M12 2 22 12 12 22 2 12z"/>', true),
  square: P('<rect x="4" y="4" width="16" height="16" rx="2.5"/>'),
  'square.3.layers.3d': P(
    '<path d="m12 3 9 4.5-9 4.5-9-4.5z"/><path d="m3 12 9 4.5 9-4.5"/><path d="m3 16.5 9 4.5 9-4.5"/>'
  ),
  'square.and.arrow.down': P(
    '<path d="M12 3v12"/><path d="m8 11 4 4 4-4"/><path d="M5 13v6a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-6"/>'
  ),
  'square.and.arrow.down.on.square': P(
    '<path d="M12 3v10"/><path d="m9 10 3 3 3-3"/><rect x="4" y="13" width="16" height="8" rx="2"/>'
  ),
  'square.and.pencil': P(
    '<path d="M11 4H5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h13a2 2 0 0 0 2-2v-6"/><path d="M18.5 2.5a2.1 2.1 0 0 1 3 3L12 15l-4 1 1-4z"/>'
  ),
  'square.grid.2x2': P(
    '<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>'
  ),
  'square.on.square': P(
    '<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/>'
  ),
  'square.stack': P(
    '<rect x="3" y="3" width="12" height="12" rx="2"/><path d="M18 7h1a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-1"/>'
  ),
  // Files & folders
  folder: P(
    '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>'
  ),
  'folder.fill': P(
    '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
    true
  ),
  'folder.badge.plus': P(
    '<path d="M12 19H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v3"/><path d="M18 14v6M15 17h6"/>'
  ),
  'folder.badge.gearshape': P(
    '<path d="M12 19H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v2"/><circle cx="17.5" cy="17.5" r="2.5"/>'
  ),
  doc: P(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/>'
  ),
  'doc.badge.plus': P(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h6"/><path d="M14 2v6h6v4"/><path d="M18 15v6M15 18h6"/>'
  ),
  'doc.on.clipboard': P(
    '<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>'
  ),
  'doc.on.doc': P(
    '<rect x="8" y="8" width="12" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h2"/>'
  ),
  'doc.richtext': P(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6M8 13h8M8 17h5"/>'
  ),
  'doc.text': P(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6M8 13h8M8 17h8M8 9h2"/>'
  ),
  'doc.text.magnifyingglass': P(
    '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h5"/><path d="M14 2v6h6v3"/><circle cx="16.5" cy="16.5" r="3"/><path d="m21 21-2.2-2.2"/>'
  ),
  'note.text': P(
    '<rect x="4" y="3" width="16" height="18" rx="2"/><path d="M8 8h8M8 12h8M8 16h5"/>'
  ),
  clipboard: P(
    '<rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>'
  ),
  // Communication & AI
  at: P('<circle cx="12" cy="12" r="4"/><path d="M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8"/>'),
  bell: P(
    '<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>'
  ),
  'bell.fill': P(
    '<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>',
    true
  ),
  'bell.slash': P(
    '<path d="M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5"/><path d="M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/><path d="m2 2 20 20"/>'
  ),
  bolt: P('<path d="M13 2 3 14h9l-1 8 10-12h-9z"/>'),
  'bolt.fill': P('<path d="M13 2 3 14h9l-1 8 10-12h-9z"/>', true),
  brain: P(
    '<path d="M9.5 2A3.5 3.5 0 0 0 6 5.5c0 .5.1 1 .3 1.4A3.5 3.5 0 0 0 4 10.2c0 1.2.6 2.3 1.5 2.9-.3.6-.5 1.2-.5 1.9A3.5 3.5 0 0 0 8.5 18.5c.6 0 1.1-.1 1.5-.4V21h4v-2.9c.4.3.9.4 1.5.4a3.5 3.5 0 0 0 3.5-3.5c0-.7-.2-1.3-.5-1.9.9-.6 1.5-1.7 1.5-2.9a3.5 3.5 0 0 0-2.3-3.3c.2-.4.3-.9.3-1.4A3.5 3.5 0 0 0 14.5 2c-1 0-1.9.4-2.5 1.1A3.4 3.4 0 0 0 9.5 2z"/><path d="M12 3v18"/>'
  ),
  'bubble.left': P(
    '<path d="M21 11.5a8.38 8.38 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.38 8.38 0 0 1-3.8-.9L3 21l1.9-5.7a8.38 8.38 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.38 8.38 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8z"/>'
  ),
  'bubble.left.and.bubble.right': P(
    '<path d="M14 9a2 2 0 0 1-2 2H6l-4 4V4c0-1.1.9-2 2-2h8a2 2 0 0 1 2 2z"/><path d="M18 9h2a2 2 0 0 1 2 2v11l-4-4h-6a2 2 0 0 1-2-2v-1"/>'
  ),
  'text.bubble': P(
    '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/><path d="M8 9h8M8 13h5"/>'
  ),
  'text.quote': P('<path d="M17 6H3M21 12H8M21 18H8M3 12v6"/>'),
  paperplane: P('<path d="m22 2-7 20-4-9-9-4z"/><path d="M22 2 11 13"/>'),
  'paperplane.fill': P('<path d="m22 2-7 20-4-9-9-4z"/>', true),
  envelope: P('<rect x="2" y="4" width="20" height="16" rx="2"/><path d="m22 7-10 6L2 7"/>'),
  sparkles: P(
    '<path d="m12 3 1.8 4.6L18.5 9l-4.7 1.4L12 15l-1.8-4.6L5.5 9l4.7-1.4z"/><path d="M19 15l.9 2.1L22 18l-2.1.9L19 21l-.9-2.1L16 18l2.1-.9z"/>'
  ),
  'wand.and.stars': P(
    '<path d="M15 4V2M15 16v-2M8 9h2M20 9h2M17.8 11.8 19 13M17.8 6.2 19 5M3 21l9-9M12.2 6.2 11 5"/>'
  ),
  lightbulb: P('<path d="M9 18h6M10 22h4M12 2a7 7 0 0 0-4 12.7V17h8v-2.3A7 7 0 0 0 12 2z"/>'),
  // Tools, layout & dev
  terminal: P('<path d="m4 17 6-6-6-6"/><path d="M12 19h8"/>'),
  gearshape: P(
    '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>'
  ),
  magnifyingglass: P('<circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/>'),
  'location.magnifyingglass': P(
    '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/><circle cx="11" cy="11" r="2"/>'
  ),
  trash: P(
    '<path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/>'
  ),
  pencil: P('<path d="M17 3a2.85 2.85 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z"/>'),
  scribble: P('<path d="M3 17c3-6 7-10 11-10 2 0 3 1.5 2 3.5S10 16 12 18s5 1 9-3"/>'),
  paintbrush: P(
    '<path d="M18.37 2.63 14 7l-1.59-1.59a2 2 0 0 0-2.82 0L8 7l9 9 1.59-1.59a2 2 0 0 0 0-2.82L17 10l4.37-4.37a2.12 2.12 0 1 0-3-3z"/><path d="M9 8c-2 3-4 3.5-7 4l8 10c2-1 6-5 6-7"/>'
  ),
  ellipsis: P(
    '<circle cx="5" cy="12" r="1.6" fill="currentColor"/><circle cx="12" cy="12" r="1.6" fill="currentColor"/><circle cx="19" cy="12" r="1.6" fill="currentColor"/>'
  ),
  'ellipsis.rectangle': P(
    '<rect x="2" y="6" width="20" height="12" rx="3"/><circle cx="8" cy="12" r="1" fill="currentColor"/><circle cx="12" cy="12" r="1" fill="currentColor"/><circle cx="16" cy="12" r="1" fill="currentColor"/>'
  ),
  'line.3.horizontal.decrease': P('<path d="M3 6h18M6 12h12M10 18h4"/>'),
  'slider.horizontal.3': P(
    '<path d="M3 6h18M3 12h18M3 18h18"/><circle cx="8" cy="6" r="2" fill="currentColor"/><circle cx="16" cy="12" r="2" fill="currentColor"/><circle cx="10" cy="18" r="2" fill="currentColor"/>'
  ),
  checklist: P('<path d="m3 7 2 2 4-4M13 7h8M3 17l2 2 4-4M13 17h8"/>'),
  'list.bullet.indent': P('<path d="M8 6h13M8 12h13M11 18h10M4 6h.01M4 12h.01M7 18h.01"/>'),
  'list.bullet.rectangle': P(
    '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M8 9h9M8 13h9M8 17h6"/>'
  ),
  'sidebar.left': P('<rect x="3" y="3" width="18" height="18" rx="2.5"/><path d="M9 3v18"/>'),
  rectangle: P('<rect x="3" y="5" width="18" height="14" rx="2"/>'),
  'rectangle.badge.xmark': P(
    '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m14 10-4 4M10 10l4 4"/>'
  ),
  'rectangle.compress.vertical': P(
    '<path d="M4 12h16M12 3v6m0 0-3-3m3 3 3-3M12 21v-6m0 0-3 3m3-3 3 3"/>'
  ),
  'rectangle.on.rectangle': P(
    '<rect x="8" y="8" width="13" height="11" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h3"/>'
  ),
  'rectangle.split.1x2': P('<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 12h18"/>'),
  'rectangle.split.2x1': P('<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M12 3v18"/>'),
  'rectangle.split.3x1': P(
    '<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M9 3v18M15 3v18"/>'
  ),
  macwindow: P('<rect x="2" y="4" width="20" height="16" rx="2.5"/><path d="M2 9h20"/>'),
  'selection.pin.in.out': P('<path d="M4 9V5h4M20 9V5h-4M4 15v4h4M20 15v4h-4"/>'),
  // Media, security, system, web
  globe: P(
    '<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a14 14 0 0 1 0 18 14 14 0 0 1 0-18z"/>'
  ),
  safari: P(
    '<circle cx="12" cy="12" r="9"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/>'
  ),
  network: P(
    '<circle cx="12" cy="12" r="9"/><path d="M3.6 9h16.8M3.6 15h16.8M12 3c2.5 3 2.5 15 0 18"/>'
  ),
  'network.slash': P('<circle cx="12" cy="12" r="9"/><path d="m3 3 18 18"/>'),
  'server.rack': P(
    '<rect x="3" y="4" width="18" height="6" rx="1.5"/><rect x="3" y="14" width="18" height="6" rx="1.5"/><circle cx="7" cy="7" r="1" fill="currentColor"/><circle cx="7" cy="17" r="1" fill="currentColor"/>'
  ),
  externaldrive: P(
    '<rect x="3" y="6" width="18" height="12" rx="2.5"/><path d="M3 14h18"/><circle cx="7" cy="16" r="1" fill="currentColor"/>'
  ),
  cpu: P(
    '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>'
  ),
  iphone: P('<rect x="6" y="2" width="12" height="20" rx="2.5"/><path d="M11 18h2"/>'),
  keyboard: P(
    '<rect x="2" y="5" width="20" height="14" rx="2"/><path d="M6 9h.01M10 9h.01M14 9h.01M18 9h.01M6 13h.01M10 13h.01M14 13h.01M18 13h.01M8 16h8"/>'
  ),
  printer: P(
    '<path d="M6 9V3h12v6"/><rect x="3" y="9" width="18" height="8" rx="2"/><path d="M6 15h12v6H6z"/>'
  ),
  'camera.viewfinder': P(
    '<path d="M4 8V5a1 1 0 0 1 1-1h3M16 4h3a1 1 0 0 1 1 1v3M20 16v3a1 1 0 0 1-1 1h-3M8 20H5a1 1 0 0 1-1-1v-3"/><circle cx="12" cy="12" r="3"/>'
  ),
  photo: P(
    '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="m21 16-5-5-8 9"/>'
  ),
  lock: P('<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>'),
  'lock.fill': P(
    '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4" fill="none" stroke="currentColor" stroke-width="2"/>',
    true
  ),
  'lock.shield': P(
    '<path d="M12 2 4 5v6c0 5.5 3.8 9.8 8 11 4.2-1.2 8-5.5 8-11V5z"/><rect x="9" y="11" width="6" height="5" rx="1"/>'
  ),
  'lock.slash': P(
    '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.4-2.1M3 3l18 18"/>'
  ),
  eye: P(
    '<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z"/><circle cx="12" cy="12" r="3"/>'
  ),
  'eye.slash': P(
    '<path d="M17.9 17.9A10.1 10.1 0 0 1 12 19c-6.5 0-10-7-10-7a18.5 18.5 0 0 1 4.2-5.1M9.9 5.2A9.7 9.7 0 0 1 12 5c6.5 0 10 7 10 7a18.5 18.5 0 0 1-2.5 3.6M2 2l20 20"/>'
  ),
  link: P(
    '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>'
  ),
  'link.badge.plus': P(
    '<path d="M10 13a5 5 0 0 0 7.54.54l2-2a5 5 0 0 0-7.07-7.07l-1.5 1.5"/><path d="M14 11a5 5 0 0 0-7.54-.54l-2 2a5 5 0 0 0 7.07 7.07"/><path d="M18 15v6M15 18h6"/>'
  ),
  pin: P(
    '<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16h14v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>'
  ),
  play: P('<polygon points="6 4 20 12 6 20 6 4"/>'),
  'play.fill': P('<polygon points="6 4 20 12 6 20 6 4"/>', true),
  'play.circle': P('<circle cx="12" cy="12" r="9"/><polygon points="10 8 16 12 10 16 10 8"/>'),
  'pause.circle': P('<circle cx="12" cy="12" r="9"/><path d="M10 9v6M14 9v6"/>'),
  'pause.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="M10 8.5v7M14 8.5v7" stroke="#000" stroke-width="2.2" fill="none" stroke-linecap="round"/>',
    true
  ),
  'stop.circle': P(
    '<circle cx="12" cy="12" r="9"/><rect x="9" y="9" width="6" height="6" rx="1"/>'
  ),
  'stop.fill': P('<rect x="6" y="6" width="12" height="12" rx="2"/>', true),
  clock: P('<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>'),
  'clock.arrow.circlepath': P(
    '<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5M12 7v5l3 2"/>'
  ),
  'calendar.badge.clock': P(
    '<rect x="3" y="4" width="16" height="16" rx="2"/><path d="M15 2v4M7 2v4M3 10h16"/><circle cx="18" cy="18" r="4"/>'
  ),
  hourglass: P(
    '<path d="M6 2h12M6 22h12M7 2v4a5 5 0 0 0 5 5 5 5 0 0 0 5-5V2M7 22v-4a5 5 0 0 1 5-5 5 5 0 0 1 5 5v4"/>'
  ),
  'chart.bar': P(
    '<path d="M4 20h16"/><rect x="5" y="12" width="3.5" height="8" rx="0.5"/><rect x="10.25" y="6" width="3.5" height="14" rx="0.5"/><rect x="15.5" y="9" width="3.5" height="11" rx="0.5"/>'
  ),
  tray: P(
    '<path d="M4 13V6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v7"/><path d="M4 13h4l2 3h4l2-3h4v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z"/>'
  ),
  shippingbox: P(
    '<path d="m12 2 9 4.5v11L12 22l-9-4.5v-11z"/><path d="m3 6.5 9 4.5 9-4.5M12 11v11"/>'
  ),
  powerplug: P('<path d="M12 22v-5M9 8V2M15 8V2M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8z"/>'),
  puzzlepiece: P(
    '<path d="M19.4 12.6a2.5 2.5 0 1 1 0-5V5a1 1 0 0 0-1-1h-2.6a2.5 2.5 0 1 0-5 0H8a1 1 0 0 0-1 1v2.6a2.5 2.5 0 1 1 0 5V16a1 1 0 0 0 1 1h2.6a2.5 2.5 0 1 1 5 0H18a1 1 0 0 0 1-1z"/>'
  ),
  'puzzlepiece.extension': P(
    '<path d="M19.4 12.6a2.5 2.5 0 1 1 0-5V5a1 1 0 0 0-1-1h-2.6a2.5 2.5 0 1 0-5 0H8a1 1 0 0 0-1 1v2.6a2.5 2.5 0 1 1 0 5V16a1 1 0 0 0 1 1h2.6a2.5 2.5 0 1 1 5 0H18a1 1 0 0 0 1-1z"/>'
  ),
  'wrench.adjustable': P(
    '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>'
  ),
  'wrench.and.screwdriver': P(
    '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>'
  ),
  tuningfork: P('<path d="M9 3v7a3 3 0 0 0 6 0V3M12 13v8"/>'),
  map: P('<path d="m3 6 6-3 6 3 6-3v15l-6 3-6-3-6 3z"/><path d="M9 3v15M15 6v15"/>'),
  moon: P('<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/>'),
  'face.smiling': P(
    '<circle cx="12" cy="12" r="9"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><circle cx="9" cy="9.5" r="0.8" fill="currentColor"/><circle cx="15" cy="9.5" r="0.8" fill="currentColor"/>'
  ),
  'hand.raised.fill': P(
    '<path d="M18 11V6a1.5 1.5 0 0 0-3 0v4M15 10V4.5a1.5 1.5 0 0 0-3 0V10M12 10V5.5a1.5 1.5 0 0 0-3 0V11M9 11V8.5a1.5 1.5 0 0 0-3 0V14a6 6 0 0 0 12 0v-3z"/>',
    true
  ),
  'info.circle': P('<circle cx="12" cy="12" r="9"/><path d="M12 16v-4M12 8h.01"/>'),
  'questionmark.circle.fill': P(
    '<circle cx="12" cy="12" r="10"/><path d="M9.5 9a2.5 2.5 0 0 1 4.8.9c0 1.6-2.3 2.1-2.3 3.3M12 17h.01" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round"/>',
    true
  ),
  'exclamationmark.circle': P('<circle cx="12" cy="12" r="9"/><path d="M12 8v4M12 16h.01"/>'),
  'exclamationmark.triangle': P(
    '<path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01"/>'
  ),
  'exclamationmark.triangle.fill': P(
    '<path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4M12 17h.01" stroke="#000" stroke-width="2" fill="none" stroke-linecap="round"/>',
    true
  ),
  'person.circle': P(
    '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="9.5" r="2.8"/><path d="M6.5 18.2a6 6 0 0 1 11 0"/>'
  ),
  'person.crop.circle': P(
    '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="9.5" r="2.8"/><path d="M6.5 18.2a6 6 0 0 1 11 0"/>'
  ),
  'person.crop.circle.badge.checkmark': P(
    '<circle cx="11" cy="12" r="8"/><circle cx="11" cy="9.5" r="2.5"/><path d="m16 17 2 2 4-4"/>'
  ),
  'person.crop.circle.badge.plus': P(
    '<circle cx="11" cy="12" r="8"/><circle cx="11" cy="9.5" r="2.5"/><path d="M19 15v6M16 18h6"/>'
  ),
  'person.text.rectangle': P(
    '<rect x="2" y="4" width="20" height="16" rx="2"/><circle cx="8" cy="10" r="2"/><path d="M14 9h5M14 13h5M5 16a3 3 0 0 1 6 0"/>'
  ),
  function: P('<path d="M9 19c1.5 0 2-1.5 2.5-7S12.5 5 14 5c1 0 1.5.5 2 1M7 11h7"/>'),
  number: P('<path d="M4 9h16M4 15h16M10 3 8 21M16 3l-2 18"/>'),
  'number.square': P(
    '<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M7 10h10M7 14h10M10 7l-1 10M15 7l-1 10"/>'
  ),
  paragraphsign: P('<path d="M13 4v16M17 4v16M19 4H9.5a4.5 4.5 0 0 0 0 9H13"/>')
}

const FALLBACK = P('<circle cx="12" cy="12" r="7"/>')

export function symbolSvg(name: string): string {
  return ICONS[name] ?? FALLBACK
}
