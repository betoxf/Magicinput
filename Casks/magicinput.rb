# frozen_string_literal: true

cask "magicinput" do
  version "0.13.0"
  sha256 "4ce5f158b18e8277f244dabdd38ce2451ade2d90ed72da8c04d49dcb73a43675"

  url "https://github.com/betoxf/Magicinput/releases/download/v#{version}/MagicInput-macOS.zip"
  name "MagicInput"
  desc "Share one keyboard and mouse with another computer"
  homepage "https://github.com/betoxf/Magicinput"

  auto_updates true
  depends_on macos: :ventura

  app "MagicInput.app"
  binary "#{appdir}/MagicInput.app/Contents/MacOS/magicinput"

  uninstall launchctl: "io.github.magicinput",
            quit:      "io.github.magicinput"

  zap trash: [
    "~/Library/Application Support/magicinput",
    "~/Library/LaunchAgents/io.github.magicinput.plist",
  ]
end
