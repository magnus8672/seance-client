// Opcode 5: validate the entire local publication before changing any pixels.
// This is a presentation transaction, not a source-video frame boundary.
export interface PixelRect { x: number; y: number; w: number; h: number; pixels: Uint8ClampedArray<ArrayBuffer> }
export function decodeAtomicUpdate(buf: ArrayBuffer, width: number, height: number): PixelRect[] {
  if (buf.byteLength < 11 || buf.byteLength > 40 * 1024 * 1024) throw new Error("Invalid update size");
  const dv = new DataView(buf);
  const w = dv.getUint16(5, true), h = dv.getUint16(7, true), count = dv.getUint16(9, true);
  if (dv.getUint8(0) !== 5 || w !== width || h !== height || w < 1 || h < 1 || w > 4096 || h > 2400 || count < 1 || count > 640) {
    throw new Error("Invalid update geometry");
  }
  const rects: PixelRect[] = [];
  let offset = 11;
  for (let i = 0; i < count; i++) {
    if (offset + 8 > buf.byteLength) throw new Error("Truncated update header");
    const x = dv.getUint16(offset, true), y = dv.getUint16(offset + 2, true);
    const rw = dv.getUint16(offset + 4, true), rh = dv.getUint16(offset + 6, true);
    offset += 8;
    const length = rw * rh * 4;
    if (!rw || !rh || x + rw > w || y + rh > h || offset + length > buf.byteLength) throw new Error("Invalid update rectangle");
    rects.push({ x, y, w: rw, h: rh, pixels: new Uint8ClampedArray(buf, offset, length) });
    offset += length;
  }
  if (offset !== buf.byteLength) throw new Error("Trailing update bytes");
  return rects;
}
