cask "vproxy" do
  version "1.17.18"
  sha256 :no_check

  url "https://github.com/mateo-ki/vproxy/releases/download/v#{version}/vproxy-#{version}-darwin-universal.dmg"
  name "VProxy"
  desc "Cross-platform proxy workstation with desktop GUI, multi-core compilers and HTTP API"
  homepage "https://github.com/mateo-ki/vproxy"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "VProxy.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-cr", "#{appdir}/VProxy.app"],
                   sudo: false
  end

  zap trash: [
    "~/Library/Application Support/vproxy",
    "~/Library/LaunchAgents/com.mateoki.vproxy.login.plist",
  ]
end
