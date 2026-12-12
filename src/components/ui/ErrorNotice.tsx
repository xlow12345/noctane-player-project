import { AlertTriangle } from "lucide-react";
import { Button } from "./Button";

interface Props {
  title?: string;
  message: string;
  onRetry?: () => void;
}

export function ErrorNotice({ title = "Something went wrong", message, onRetry }: Props) {
  return (
    <div className="app-status flex flex-1 flex-col items-center justify-center gap-3 px-8 text-center">
      <div className="flex h-14 w-14 items-center justify-center rounded-panel bg-danger/15 text-danger">
        <AlertTriangle className="h-6 w-6" strokeWidth={1.5} />
      </div>
      <h2 className="text-lg font-semibold">{title}</h2>
      <p role="alert" className="max-w-md break-words text-fg-dim">{message}</p>
      {onRetry && (
        <Button onClick={onRetry} className="mt-2">
          Try again
        </Button>
      )}
    </div>
  );
}
