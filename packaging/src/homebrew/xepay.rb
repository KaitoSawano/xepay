# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

# Homebrew formula for XEPAY CHAIN (prebuilt release binaries).
#
# Put this file in a tap (a repository named homebrew-xepay, folder Formula/) and install with
#   brew install xepay-project/xepay/xepay
#
# The @SHA256_...@ values are filled in by packaging/src/update-checksums.sh from the .sha256 files
# of the GitHub release. Do not publish the formula before they are replaced.
# Written without being run; test it with "brew install --build-from-source" and "brew test xepay".
class Xepay < Formula
  desc "XEPAY CHAIN (XEPC) node, command line tool and miner"
  homepage "https://github.com/xepay-project/xepay"
  version "0.3.0"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/xepay-project/xepay/releases/download/v#{version}/xepay-macos-arm64.tar.gz"
      sha256 "@SHA256_MACOS_ARM64@"
    end
    on_intel do
      url "https://github.com/xepay-project/xepay/releases/download/v#{version}/xepay-macos-x64.tar.gz"
      sha256 "@SHA256_MACOS_X64@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/xepay-project/xepay/releases/download/v#{version}/xepay-linux-arm64.tar.gz"
      sha256 "@SHA256_LINUX_ARM64@"
    end
    on_intel do
      url "https://github.com/xepay-project/xepay/releases/download/v#{version}/xepay-linux-x64.tar.gz"
      sha256 "@SHA256_LINUX_X64@"
    end
  end

  def install
    bin.install "xepay", "xepayd", "xepay-miner", "xepay-genesis"
  end

  service do
    run [opt_bin/"xepayd"]
    keep_alive true
    log_path var/"log/xepayd.log"
    error_log_path var/"log/xepayd.log"
  end

  def caveats
    <<~EOS
      The node keeps its data (including wallet.dat) in:
        ~/Library/Application Support/Xepay   (macOS)
        ~/.xepay                              (Linux)
      Back up wallet.dat and encrypt the wallet: xepay encryptwallet "<passphrase>"
    EOS
  end

  test do
    assert_predicate bin/"xepayd", :exist?
    assert_predicate bin/"xepay", :executable?
  end
end
