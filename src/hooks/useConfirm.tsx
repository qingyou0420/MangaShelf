import { useCallback, useState } from "react";
import { ConfirmDialog } from "../components/ConfirmDialog";

export interface ConfirmOptions {
  title?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

export type ConfirmFn = (
  message: string,
  options?: ConfirmOptions,
) => Promise<boolean>;

export function useConfirm() {
  const [request, setRequest] = useState<{
    message: string;
    options?: ConfirmOptions;
    resolve: (value: boolean) => void;
  }>();

  const confirm: ConfirmFn = useCallback(
    (message: string, options?: ConfirmOptions) => {
      return new Promise<boolean>((resolve) => {
        setRequest((prev) => {
          prev?.resolve(false);
          return { message, options, resolve };
        });
      });
    },
    [],
  );

  function close(value: boolean) {
    request?.resolve(value);
    setRequest(undefined);
  }

  const dialog = request ? (
    <ConfirmDialog
      title={request.options?.title}
      message={request.message}
      confirmLabel={request.options?.confirmLabel}
      cancelLabel={request.options?.cancelLabel}
      danger={request.options?.danger}
      onConfirm={() => close(true)}
      onCancel={() => close(false)}
    />
  ) : null;

  return { confirm, dialog, isConfirmOpen: Boolean(request) };
}
