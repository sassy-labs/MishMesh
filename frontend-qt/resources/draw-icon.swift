// Draws the app icon (MishMesh.png, 1024 × 1024): swiftc -O draw-icon.swift -o draw-icon && ./draw-icon MishMesh.png
// Then MishMesh.icns from it with sips (16 to 1024) and iconutil -c icns.

import AppKit
import simd

let size: CGFloat = 1024
let cs = CGColorSpace(name: CGColorSpace.displayP3)!
let ctx = CGContext(data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0,
                    space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
func color(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
    CGColor(colorSpace: cs, components: [r, g, b, a])!
}
// macOS icon grid: an 824 pt rounded square centred in 1024, with a soft drop shadow.
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let shape = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: color(0, 0, 0, 0.35))
ctx.addPath(shape); ctx.setFillColor(color(0.1, 0.1, 0.2)); ctx.fillPath()
ctx.restoreGState()
ctx.saveGState()
ctx.addPath(shape); ctx.clip()
let background = CGGradient(colorsSpace: cs, colors: [color(0.33, 0.38, 0.98), color(0.12, 0.10, 0.36)] as CFArray,
                            locations: [0, 1])!
ctx.drawLinearGradient(background, start: CGPoint(x: 300, y: 924), end: CGPoint(x: 724, y: 100), options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
// A faint glow behind the shape.
let glow = CGGradient(colorsSpace: cs, colors: [color(0.6, 0.75, 1, 0.45), color(0.6, 0.75, 1, 0)] as CFArray,
                      locations: [0, 1])!
ctx.drawRadialGradient(glow, startCenter: CGPoint(x: 512, y: 540), startRadius: 0,
                       endCenter: CGPoint(x: 512, y: 540), endRadius: 420, options: [])

// A low-poly icosahedron, turned to show its facets, lit from the upper left.
let p: Double = (1 + 5.0.squareRoot()) / 2
var vertices: [SIMD3<Double>] = [
    [-1, p, 0], [1, p, 0], [-1, -p, 0], [1, -p, 0], [0, -1, p], [0, 1, p],
    [0, -1, -p], [0, 1, -p], [p, 0, -1], [p, 0, 1], [-p, 0, -1], [-p, 0, 1],
]
let faces: [[Int]] = [
    [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2],
    [10, 7, 6], [7, 1, 8], [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5],
    [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
]
func rotate(_ v: SIMD3<Double>, _ a: Double, _ b: Double) -> SIMD3<Double> {
    let y = SIMD3(v.x * cos(a) + v.z * sin(a), v.y, -v.x * sin(a) + v.z * cos(a))
    return SIMD3(y.x, y.y * cos(b) - y.z * sin(b), y.y * sin(b) + y.z * cos(b))
}
vertices = vertices.map { rotate(simd_normalize($0), 0.25, 0.5) }
let scale = 300.0, centre = SIMD2(512.0, 520.0)
func screen(_ v: SIMD3<Double>) -> CGPoint { CGPoint(x: centre.x + v.x * scale, y: centre.y + v.y * scale) }
let light = simd_normalize(SIMD3(-0.5, 0.7, 0.6))
let ordered = faces.sorted { a, b in
    a.map { vertices[$0].z }.reduce(0, +) < b.map { vertices[$0].z }.reduce(0, +)
}
var visible = Set<Int>()
for face in ordered {
    let (a, b, c) = (vertices[face[0]], vertices[face[1]], vertices[face[2]])
    let normal = simd_normalize(simd_cross(b - a, c - a))
    guard normal.z > 0 else { continue }
    visible.formUnion(face)
    let shade = max(0, simd_dot(normal, light))
    let path = CGMutablePath()
    path.move(to: screen(a)); path.addLine(to: screen(b)); path.addLine(to: screen(c)); path.closeSubpath()
    ctx.addPath(path)
    ctx.setFillColor(color(0.55 + 0.45 * shade, 0.62 + 0.38 * shade, 0.95 + 0.05 * shade, 0.93))
    ctx.fillPath()
    ctx.addPath(path)
    ctx.setStrokeColor(color(1, 1, 1, 0.95)); ctx.setLineWidth(9); ctx.setLineJoin(.round)
    ctx.strokePath()
}
// Front vertices as selected points, in the editor's orange.
for v in visible.map({ vertices[$0] }) {
    let pt = screen(v)
    ctx.setFillColor(color(1, 0.55, 0.15))
    ctx.fillEllipse(in: CGRect(x: pt.x - 20, y: pt.y - 20, width: 40, height: 40))
    ctx.setStrokeColor(color(1, 1, 1)); ctx.setLineWidth(6)
    ctx.strokeEllipse(in: CGRect(x: pt.x - 20, y: pt.y - 20, width: 40, height: 40))
}
ctx.restoreGState()
let image = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: image)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
