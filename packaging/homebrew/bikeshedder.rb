# frozen_string_literal: true

# The release workflow fills in the @PLACEHOLDERS@ and pushes the result to
# Formula/bikeshedder.rb in jsalvet/homebrew-tap.
class Bikeshedder < Formula
  desc "Native code review for GitHub and GitLab"
  homepage "https://bikeshedder.app"
  version "@VERSION@"
  license "GPL-3.0-or-later"

  on_arm do
    url "https://github.com/jsalvet/bikeshedder/releases/download/v@VERSION@/bikeshedder-@VERSION@-aarch64-apple-darwin.tar.gz"
    sha256 "@SHA256_ARM@"
  end
  on_intel do
    url "https://github.com/jsalvet/bikeshedder/releases/download/v@VERSION@/bikeshedder-@VERSION@-x86_64-apple-darwin.tar.gz"
    sha256 "@SHA256_INTEL@"
  end

  depends_on :macos

  def install
    bin.install "bs"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/bs --version")
  end
end
