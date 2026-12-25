class Peekabyte < Formula
  desc "Tiny viewer for markdown, PDFs, images and code"
  homepage "https://github.com/adi-suresh01/peekabyte"
  url "https://github.com/adi-suresh01/peekabyte/releases/download/v@VERSION@/peekabyte-@VERSION@-arm64.tar.gz"
  sha256 "@SHA256@"
  license all_of: ["MIT", "OFL-1.1"]

  depends_on arch: :arm64
  depends_on macos: :sonoma
  depends_on :macos

  def install
    prefix.install "Peekabyte.app"
    # The command puts the app into ~/Applications, where Homebrew may not write.
    inreplace "md", /^from=$/, "from=#{opt_prefix}/Peekabyte.app"
    bin.install "md" => "peekabyte"
    bin.install_symlink "peekabyte" => "md"
  end

  def caveats
    <<~EOS
      Run `peekabyte` once. It puts Peekabyte.app into ~/Applications and opens it.
      `md` is the same command, but Oh My Zsh uses that name for making folders.

      Peekabyte is not notarized by Apple. Its source is at
        #{homepage}

      To remove it, also move ~/Applications/Peekabyte.app to the Trash.
    EOS
  end

  test do
    system "codesign", "--verify", "--deep", "--strict", prefix/"Peekabyte.app"
    assert_match version.to_s, shell_output("defaults read #{prefix}/Peekabyte.app/Contents/Info CFBundleShortVersionString")
  end
end
