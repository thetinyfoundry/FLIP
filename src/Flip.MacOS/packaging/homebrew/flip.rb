cask "flip" do
  version "1.0.1"
  sha256 :no_check

  url "https://github.com/thetinyfoundry/FLIP/releases/download/v#{version}/FLIP_#{version}_universal.dmg"
  name "FLIP"
  desc "Radial drag-and-drop file converter, quick tools & QuickLook preview"
  homepage "https://github.com/thetinyfoundry/FLIP"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :sequoia"

  app "FLIP.app"
  binary "#{appdir}/FLIP.app/Contents/MacOS/flip"

  caveats <<~EOS
    FLIP works offline with Apple ImageIO, PDFKit, Vision OCR, and AVFoundation.
    For extra video/audio, document, ebook, or speech-to-text conversions, install optional engines:
      brew install ffmpeg pandoc whisper-cpp libreoffice
    Grant Accessibility permission in System Settings when prompted to enable drag triggers.
  EOS

  zap trash: [
    "~/Library/Application Support/FLIP",
    "~/Library/Caches/com.thetinyfoundry.flip",
    "~/Library/LaunchAgents/com.thetinyfoundry.flip.plist",
    "~/Library/Preferences/com.thetinyfoundry.flip.plist",
  ]
end
