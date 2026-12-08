import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "./i18n";
import { LongShotResult } from "./LongShotResult";

const props = {
  url: "blob:long-shot-preview",
  onCopy: () => undefined,
  onSave: () => undefined,
  onCancel: () => undefined,
};

describe("LongShotResult", () => {
  beforeEach(() => {
    setLocale("zh");
  });

  it("keeps the skipped-frame notice in the footer, outside the image", () => {
    const html = renderToStaticMarkup(<LongShotResult {...props} skippedFrames={5} />);
    const footer = html.indexOf('<footer class="long-shot-footer">');
    const warning = html.indexOf('class="long-shot-warning" role="status"');

    expect(html).toContain('<img src="blob:long-shot-preview" alt=""/>');
    expect(footer).toBeGreaterThan(html.indexOf("<img"));
    expect(warning).toBeGreaterThan(footer);
    expect(html).toContain("不会写入图片");
    expect(html).toContain("有 5 帧");
  });

  it("omits the notice when no frames were skipped", () => {
    const html = renderToStaticMarkup(<LongShotResult {...props} skippedFrames={0} />);

    expect(html).not.toContain("long-shot-warning");
    expect(html).toContain("复制长图");
    expect(html).toContain("保存长图");
  });

  it("also makes the English notice explicitly preview-only", () => {
    setLocale("en");
    const html = renderToStaticMarkup(<LongShotResult {...props} skippedFrames={5} />);

    expect(html).toContain("not included in the image");
    expect(html).toContain("5 frames");
  });
});
