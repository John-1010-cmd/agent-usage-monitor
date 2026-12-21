// Run from the repository root on macOS: swift scripts/render-app-icon.swift
// The sidebar, Tauri and AppIcon.icns share this set of RGBA PNGs.
import AppKit
import ImageIO

let directory = URL(fileURLWithPath: "src-tauri/icons", isDirectory: true)
let master = directory.appendingPathComponent("source/p3-deep-sea.png")
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let checkOnly = CommandLine.arguments.dropFirst().first == "--check"

guard let source = CGImageSourceCreateWithURL(master as CFURL, nil),
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
      image.width == image.height, image.width >= 1024,
      image.alphaInfo != .none else {
    fatalError("Expected the square P3 Deep Sea master with transparency, at least 1024 px.")
}

for size in [16, 32, 64, 128, 256, 512, 1024] {
    let bitmap = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4,
                           space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    // Always resample the selected artwork directly, including its original
    // transparent margins. Cascading smaller sizes softens the pixel steps.
    bitmap.interpolationQuality = .high
    bitmap.draw(image, in: CGRect(x: 0, y: 0, width: size, height: size))
    let png = NSBitmapImageRep(cgImage: bitmap.makeImage()!).representation(using: .png, properties: [:])!
    let name = size == 128 ? "icon" : "icon-\(size)"
    let url = directory.appendingPathComponent("\(name).png")
    if checkOnly {
        guard try Data(contentsOf: url) == png else { fatalError("Stale asset: \(url.lastPathComponent)") }
    } else {
        try png.write(to: url, options: .atomic)
    }
}
