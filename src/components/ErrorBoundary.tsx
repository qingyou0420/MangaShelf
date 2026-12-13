import { Component, type ErrorInfo, type ReactNode } from "react";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error("[MangaShelf ErrorBoundary]", error, info.componentStack);
  }

  private handleReset = (): void => {
    this.setState({ error: null });
  };

  render(): ReactNode {
    const { error } = this.state;
    if (!error) {
      return this.props.children;
    }
    return (
      <div
        role="alert"
        style={{
          minHeight: "100dvh",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          gap: "12px",
          padding: "32px",
          background: "#161412",
          color: "#f0ece8",
          textAlign: "center",
        }}
      >
        <h2 style={{ margin: 0, fontSize: "18px" }}>界面渲染遇到了意外问题</h2>
        <p
          style={{
            margin: 0,
            maxWidth: "560px",
            fontSize: "13px",
            color: "#a39890",
            wordBreak: "break-word",
          }}
        >
          {error.message || String(error)}
        </p>
        <div style={{ display: "flex", gap: "10px", marginTop: "6px" }}>
          <button
            type="button"
            className="primary-action"
            onClick={this.handleReset}
          >
            重新加载视图
          </button>
          <button
            type="button"
            className="secondary-action"
            onClick={() => window.location.reload()}
          >
            刷新应用窗口
          </button>
        </div>
      </div>
    );
  }
}
