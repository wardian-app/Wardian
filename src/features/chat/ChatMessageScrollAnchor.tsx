import { Component, type ContextType, type ReactNode } from "react";
import { ChatBodyScroll } from "./chatScrollAnchor";

type Props = { fullText: string | null; children: ReactNode };

/** Keep the latest message in view when an asynchronously loaded body changes the transcript height. */
export class ChatMessageScrollAnchor extends Component<Props, object, boolean> {
  static contextType = ChatBodyScroll;
  declare context: ContextType<typeof ChatBodyScroll>;

  getSnapshotBeforeUpdate(previous: Props): boolean {
    return this.props.fullText !== null && previous.fullText !== this.props.fullText
      && this.context?.followsTail() === true;
  }

  componentDidUpdate(_previous: Props, _state: object, followsTail: boolean) {
    if (followsTail) this.context?.restoreTail();
  }

  render() {
    return this.props.children;
  }
}
