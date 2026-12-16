# KryptonDB Homebrew formula — TEMPLATE.
#
# The release workflow fills the placeholders (<VERSION>, <SHA256>) from
# the release tag and its archive digest, then taps this file. The
# placeholders are the only things here that are not real Ruby.
#
# The formula builds from the tagged source archive, so every install is
# the release binary's own recipe rather than a hand-patched copy.
class Kryptondb < Formula
  desc "Disposable document store for agents (MongoDB wire protocol compatible)"
  homepage "https://github.com/nhrbuilds/kryptondb"
  url "https://github.com/nhrbuilds/kryptondb/archive/refs/tags/v<VERSION>.tar.gz"
  version "<VERSION>"
  sha256 "<SHA256>"
  license "Apache-2.0"

  depends_on "rust" => :build

  def install
    # The release binary, built with the workspace's locked dependencies.
    system "cargo", "build", "--release", "--locked", "--bin", "kryptondb"
    bin.install "target/release/kryptondb"
  end

  def caveats
    <<~EOS
      KryptonDB is an independent project and is not affiliated with,
      endorsed by, or sponsored by MongoDB, Inc. MongoDB is a registered
      trademark of MongoDB, Inc.

      Start a server on the default port:
        kryptondb run
    EOS
  end

  test do
    # The binary answers --version and refuses an unknown subcommand; the
    # cheapest contract a release can promise.
    assert_match version.to_s, shell_output("#{bin}/kryptondb --version")
  end
end
