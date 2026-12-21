// Inspect the three visible display interiors in the fixed 960×540 Tide pose.
// Exclude the bevels and JPEG blocks at the boundaries of each placement.
import Foundation
import ImageIO

func interiors(_ file: URL) -> [Data] {
    let source = CGImageSourceCreateWithURL(file as CFURL, nil)!
    let image = CGImageSourceCreateImageAtIndex(source, 0, nil)!
    precondition(image.width == 960 && image.height == 540)
    let pixels = image.dataProvider!.data! as Data
    let stride = image.bytesPerRow
    let bpp = image.bitsPerPixel / 8
    precondition(bpp >= 3)
    return [(210, 305, 420, 380), (560, 48, 912, 224), (560, 304, 912, 512)].map { x, y, right, bottom in
        var bytes = Data()
        for row in y..<bottom {
            let start = row * stride + x * bpp
            bytes.append(pixels[start..<(start + (right - x) * bpp)])
        }
        return bytes
    }
}

for path in CommandLine.arguments.dropFirst() {
    let root = URL(fileURLWithPath: path)
    func frame(_ name: String) -> [Data] {
        interiors(root.appendingPathComponent(name + ".jpg"))
    }
    let blank = frame("empty")
    let both = frame("both")
    let remaining = frame("one")
    let updated = frame("updated")
    for index in 0..<3 {
        precondition(both[index] != blank[index], "unlit display \\(index)")
        precondition(remaining[index] == (index == 2 ? both[index] : blank[index]), "wrong clear \\(index)")
        precondition((updated[index] != remaining[index]) == (index == 2), "wrong update \\(index)")
    }
    for name in ["revoked", "unapproved", "end"] {
        precondition(frame(name) == blank, "stale frame after \\(name)")
    }
    precondition(frame("rebound") == remaining)
    print("Verified both copies clear and the independent display keeps updating in", root.lastPathComponent)
}
