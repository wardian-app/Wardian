import { Component, type ContextType, type ReactNode } from "react";
import { ChatBodyScroll, type ChatScrollSnapshot as Snapshot } from "./chatScrollAnchor";

type Props = { fullText: string | null; manual: boolean; pending: boolean; children: ReactNode };

/** Keep the latest message in view when an asynchronously loaded body changes the transcript height. */
export class ChatMessageScrollAnchor extends Component<Props, object, Snapshot> {
  static contextType = ChatBodyScroll;
  declare context: ContextType<typeof ChatBodyScroll>;

  getSnapshotBeforeUpdate(previous: Props): Snapshot {
    return previous.fullText !== this.props.fullText || (previous.pending && !this.props.pending)
      ? this.context?.snapshot(this.props.manual) ?? null : null;
  }

  componentDidUpdate(_previous: Props, _state: object, snapshot: Snapshot) {
    if (snapshot) this.context?.restore(snapshot);
  }

  render() {
    return <>{this.props.children}{this.props.pending && <span hidden data-chat-body-pending />}</>;
  }
}
