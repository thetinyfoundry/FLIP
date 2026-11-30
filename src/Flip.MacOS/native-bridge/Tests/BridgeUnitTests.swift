import Foundation
import CoreGraphics
import ImageIO

private struct TestRunner {
    private(set) var passed = 0
    private(set) var failed = 0

    mutating func run(_ name: String, _ body: () throws -> Void) {
        do {
            try body()
            passed += 1
            print("PASS: \(name)")
        } catch {
            failed += 1
            print("FAIL: \(name) -> \(error)")
        }
    }
}

private enum TestFailure: Error, CustomStringConvertible {
    case assertionFailed(String)

    var description: String {
        switch self {
        case .assertionFailed(let message):
            return message
        }
    }
}

private func expect(_ condition: @autoclosure () -> Bool, _ message: String) throws {
    if !condition() {
        throw TestFailure.assertionFailed(message)
    }
}

@main
struct BridgeUnitTests {
    static func main() {
        var runner = TestRunner()

        runner.run("Test 1: 4 rapid triggers allocate slots 0..3 without stealing") {
            var pool = PolyphonicVoicePool(maxVoices: 4)
            var gens: [UInt64] = []
            for expectedSlot in 0..<4 {
                let res = pool.acquire()
                try expect(res.slotIndex == expectedSlot, "expected slot \(expectedSlot), got \(res.slotIndex)")
                try expect(!res.stolen, "expected stolen == false for slot \(expectedSlot)")
                try expect(res.generation > 0, "expected non-zero generation")
                gens.append(res.generation)
            }
            try expect(pool.activeCount == 4, "expected activeCount == 4, got \(pool.activeCount)")
            try expect(pool.slots.allSatisfy { $0.isBusy }, "expected all 4 slots busy")
            try expect(gens.count == 4, "expected 4 generations")
        }

        runner.run("Test 2: 5th trigger steals oldest slot 0 leaving slots 1..3 busy") {
            var pool = PolyphonicVoicePool(maxVoices: 4)
            for _ in 0..<4 {
                _ = pool.acquire()
            }
            let fifth = pool.acquire()
            try expect(fifth.slotIndex == 0, "expected 5th trigger to steal slot 0, got \(fifth.slotIndex)")
            try expect(fifth.stolen, "expected 5th trigger stolen == true")
            try expect(pool.activeCount == 4, "expected activeCount == 4")
            try expect(pool.slots[0].isBusy && pool.slots[1].isBusy && pool.slots[2].isBusy && pool.slots[3].isBusy,
                       "expected all 4 slots busy after stealing")
        }

        runner.run("Test 3: Stale completion callback for stolen slot 0 does not clear isBusy") {
            var pool = PolyphonicVoicePool(maxVoices: 4)
            let first = pool.acquire()
            _ = pool.acquire()
            _ = pool.acquire()
            _ = pool.acquire()
            let stolen = pool.acquire()
            try expect(stolen.slotIndex == 0 && stolen.stolen, "expected slot 0 to be stolen")
            try expect(stolen.generation != first.generation, "expected generation to advance on steal")

            let released = pool.release(slotIndex: first.slotIndex, generation: first.generation)
            try expect(!released, "expected stale release to return false")
            try expect(pool.slots[0].isBusy, "expected slot 0 to remain busy after stale callback")
            try expect(pool.activeCount == 4, "expected activeCount to stay 4")
        }

        runner.run("Test 4: Releasing slot 2 with matching generation makes slot 2 next allocated without stealing") {
            var pool = PolyphonicVoicePool(maxVoices: 4)
            _ = pool.acquire() // 0
            _ = pool.acquire() // 1
            let slot2 = pool.acquire() // 2
            _ = pool.acquire() // 3

            let released = pool.release(slotIndex: slot2.slotIndex, generation: slot2.generation)
            try expect(released, "expected matching-generation release to return true")
            try expect(!pool.slots[2].isBusy, "expected slot 2 to be free")
            try expect(pool.activeCount == 3, "expected activeCount == 3")

            let next = pool.acquire()
            try expect(next.slotIndex == 2, "expected slot 2 to be reallocated, got \(next.slotIndex)")
            try expect(!next.stolen, "expected stolen == false when slot 2 is free")
            try expect(pool.activeCount == 4, "expected activeCount == 4")
        }

        runner.run("Test 5: 20 rapid triggers never exceed 4 active voices and steal in FIFO order") {
            var pool = PolyphonicVoicePool(maxVoices: 4)
            for i in 0..<20 {
                let res = pool.acquire()
                let expectedSlot = i % 4
                let expectedStolen = i >= 4
                try expect(res.slotIndex == expectedSlot, "trigger \(i): expected slot \(expectedSlot), got \(res.slotIndex)")
                try expect(res.stolen == expectedStolen, "trigger \(i): expected stolen == \(expectedStolen)")
                try expect(pool.activeCount <= 4, "activeCount exceeded 4: \(pool.activeCount)")
                try expect(pool.activeCount == min(i + 1, 4), "unexpected activeCount \(pool.activeCount) at \(i)")
            }
        }

        runner.run("Test 6: AppleScript path validator rejects \\n and \\r and accepts spaces/quotes") {
            do {
                _ = try MediaAndDocs.escapeAppleScriptPath("/tmp/bad\npath.pages")
                throw TestFailure.assertionFailed("expected \\n path to throw")
            } catch BridgeError.invalidArguments {
                // expected
            }

            do {
                _ = try MediaAndDocs.escapeAppleScriptPath("/tmp/bad\rpath.numbers")
                throw TestFailure.assertionFailed("expected \\r path to throw")
            } catch BridgeError.invalidArguments {
                // expected
            }

            let normal = try MediaAndDocs.escapeAppleScriptPath("/tmp/My Folder/Doc \"v1\" \\ final.pages")
            try expect(
                normal == "/tmp/My Folder/Doc \\\"v1\\\" \\\\ final.pages",
                "unexpected escaped output: \(normal)"
            )
        }

        runner.run("Test 7: Thumbnail generator encodes valid PNG and rejects missing paths") {
            let missing = MediaAndDocs.generateThumbnail(path: "/nonexistent/flip_missing_test_file.png", size: 96)
            try expect((missing["ok"] as? Bool) == false, "expected ok == false for missing file")

            let tmpURL = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("flip_thumb_test_\(UUID().uuidString).png")
            defer { try? FileManager.default.removeItem(at: tmpURL) }

            let cs = CGColorSpaceCreateDeviceRGB()
            if let ctx = CGContext(data: nil, width: 32, height: 32, bitsPerComponent: 8, bytesPerRow: 128, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
               let img = ctx.makeImage(),
               let dest = CGImageDestinationCreateWithURL(tmpURL as CFURL, "public.png" as CFString, 1, nil) {
                CGImageDestinationAddImage(dest, img, nil)
                CGImageDestinationFinalize(dest)
            }

            let thumb = MediaAndDocs.generateThumbnail(path: tmpURL.path, size: 96)
            try expect((thumb["ok"] as? Bool) == true, "expected thumbnail ok == true")
            let b64 = thumb["pngBase64"] as? String ?? ""
            try expect(b64.hasPrefix("iVBORw0KGgo"), "expected valid PNG base64 prefix, got \(b64.prefix(16))")
        }

        runner.run("Test 8: Finder fast selection probe returns valid paths without hanging") {
            let files = FinderBridge.getFinderSelectionFast(timeoutSeconds: 1.5)
            for p in files {
                try expect(!p.isEmpty, "selected path should not be empty")
            }
        }

        print("Summary: \(runner.passed) passed, \(runner.failed) failed")
        if runner.failed > 0 {
            exit(1)
        }
    }
}
