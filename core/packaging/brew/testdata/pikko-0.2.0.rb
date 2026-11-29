class Pikko < Formula
  desc "AI assistant core for your computer: agentd and the pikko command"
  homepage "https://github.com/pikkoos/pikko-os"
  version "0.2.0"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/pikkoos/pikko-os/releases/download/v0.2.0/pikko-0.2.0-aarch64-apple-darwin.tar.gz"
      sha256 "b9c7cff4ee4c38a4eafa9af35365e8b5b5c8cf992b0580db8120dd371197f208"
    end
    on_intel do
      url "https://github.com/pikkoos/pikko-os/releases/download/v0.2.0/pikko-0.2.0-x86_64-apple-darwin.tar.gz"
      sha256 "134f50e2f84fca92263116c5a23fe9693e8bf0da4b046c37ea1a0c760ea0ceec"
    end
  end

  def install
    bin.install "agentd", "pikko"
  end

  service do
    run [opt_bin/"agentd"]
    log_path var/"log/pikko-agentd.log"
    error_log_path var/"log/pikko-agentd.log"
  end

  def caveats
    <<~EOS
      Start Pikko now and at every login:
        brew services start pikko
    EOS
  end

  test do
    assert_match "Ask your computer", shell_output("#{bin}/pikko --help")
  end
end
