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
  version "1.2.0"
  license "MIT"

  livecheck do
    url :homepage
    strategy :github_latest
  end

  on_macos do
    on_arm do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "0f925b45179357cd847b379f4850e304aba4083ae356d0f6a80bc46e4a015a7e"
    end

    on_intel do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-x86_64-apple-darwin.tar.gz"
      # Placeholder: pending cross-platform CI build for v1.2.0
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-aarch64-unknown-linux-gnu.tar.gz"
      # Placeholder: pending cross-platform CI build for v1.2.0
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end

    on_intel do
      url "https://github.com/psb-001/ultimaterouter/releases/download/v#{version}/ultimate-router-cli-x86_64-unknown-linux-gnu.tar.gz"
      # Placeholder: pending cross-platform CI build for v1.2.0
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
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
