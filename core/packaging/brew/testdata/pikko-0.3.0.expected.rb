class Pikko < Formula
  desc "AI assistant core for your computer: agentd and the pikko command"
  homepage "https://github.com/pikkoos/pikko-os"
  version "0.3.0"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/pikkoos/pikko-os/releases/download/v0.3.0/pikko-0.3.0-aarch64-apple-darwin.tar.gz"
      sha256 "1111111111111111111111111111111111111111111111111111111111111111"
    end
    on_intel do
      url "https://github.com/pikkoos/pikko-os/releases/download/v0.3.0/pikko-0.3.0-x86_64-apple-darwin.tar.gz"
      sha256 "2222222222222222222222222222222222222222222222222222222222222222"
    end
  end

  def install
    bin.install "agentd", "pikko"
  end

  service do
    run [opt_bin/"agentd"]
    keep_alive true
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
