# typed: false
# frozen_string_literal: true

# Homebrew formula template for Ultimate Router (`ur` / `ultimaterouter`).
#
# Release maintenance:
#   1. Update `version` below to match the GitHub Release tag (without the `v` prefix).
#   2. Replace each `sha256` placeholder with the corresponding SHA-256 digest from
#      `SHA256SUMS.txt` attached to the GitHub Release.
#   3. Copy this file to your Homebrew tap repository as `Formula/ultimate-router.rb`.
#
# Install from a tap:
#   brew tap psb-001/tap
#   brew install ultimate-router
class UltimateRouter < Formula
  desc "Native Rust LLM routing gateway, protocol translator, and coding-agent CLI"
  homepage "https://github.com/psb-001/ultimaterouter"
  version "1.0.0"
  license "MIT"

  livecheck do
    url :homepage
    strategy :github_latest
  end

  on_macos do
    on_arm do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-aarch64-apple-darwin.tar.gz"
      sha256 "0bcaba5f8a5bb834e8b556979762502b913b199dfa496f2d9519f5dc4d87d81a"
    end

    on_intel do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-x86_64-apple-darwin.tar.gz"
      sha256 "32561e9cd45183d4705f54cf514c4ca56cd443437fd018e99265f5327ca31a64"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "292372d2782b3de7b83a200698d27e8291b326222666d9a27631dac5e72a1cc3"
    end

    on_intel do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "ffb5cb5e1d5e93b0a737571f9259f17eda4da75d868dd68212e574d4c579c350"
    end
  end

  def install
    bin.install "ur"
    bin.install "ultimaterouter"
  end

  def caveats
    <<~EOS
      Ultimate Router CLI binaries have been installed as:
        - ur
        - ultimaterouter

      Quickstart:
        # Start the background gateway daemon (default: http://127.0.0.1:3456)
        ur start

        # Or run the gateway in the foreground
        ur serve

        # Open the embedded Kumo Web Console in your browser
        http://127.0.0.1:3456/ui

        # Import an existing claude-code-router configuration
        ur import-ccr

        # Launch Claude Code or another coding agent through Ultimate Router
        ur code
        ur run codex

      Native macOS Desktop Studio (Ultimate Router.app) is available from:
        https://github.com/psb-001/ultimaterouter/releases
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/ur --version")
    assert_match version.to_s, shell_output("#{bin}/ultimaterouter --version")
  end
end
