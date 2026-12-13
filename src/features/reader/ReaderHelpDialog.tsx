import { memo, useRef } from "react";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap";

interface ReaderHelpDialogProps {
  onClose: () => void;
}

export const ReaderHelpDialog = memo(function ReaderHelpDialog({
  onClose,
}: ReaderHelpDialogProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(dialogRef, true);

  return (
    <div
      className="reader-help"
      role="presentation"
      onClick={onClose}
    >
      <div
        ref={dialogRef}
        className="reader-help-card"
        role="dialog"
        aria-modal="true"
        aria-label="快捷键"
        tabIndex={-1}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="reader-help-head">
          <strong>快捷键</strong>
          <button
            type="button"
            className="tool-button compact-action"
            onClick={onClose}
          >
            关闭
          </button>
        </div>
        <dl>
          <div>
            <dt>← → / A D / 空格</dt>
            <dd>翻页 / 条漫滚屏</dd>
          </div>
          <div>
            <dt>[ ]</dt>
            <dd>上 / 下话</dd>
          </div>
          <div>
            <dt>Ctrl + 滚轮 / 双击中央</dt>
            <dd>以光标为中心缩放（放大后双击任意处还原）/ 条漫调宽</dd>
          </div>
          <div>
            <dt>Shift + P / O</dt>
            <dd>双页跨页奇偶偏移</dd>
          </div>
          <div>
            <dt>B</dt>
            <dd>添加 / 取消当前页书签</dd>
          </div>
          <div>
            <dt>G</dt>
            <dd>页面缩略图概览</dd>
          </div>
          <div>
            <dt>P</dt>
            <dd>自动阅读</dd>
          </div>
          <div>
            <dt>F</dt>
            <dd>收藏</dd>
          </div>
          <div>
            <dt>F11</dt>
            <dd>全屏</dd>
          </div>
          <div>
            <dt>Esc</dt>
            <dd>退出全屏 / 返回</dd>
          </div>
          <div>
            <dt>?</dt>
            <dd>开关此面板</dd>
          </div>
        </dl>
      </div>
    </div>
  );
});
