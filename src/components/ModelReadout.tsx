type ModelReadoutProps = {
  name: string;
  detail: string;
  className?: string;
  summaryClassName?: string;
};

/** A compact model name that reveals its evidence on demand, including on touch. */
export function ModelReadout({ name, detail, className, summaryClassName = "" }: ModelReadoutProps) {
  return (
    <details className={className}>
      <summary
        aria-description={detail}
        className={"list-none cursor-pointer hover:underline focus-visible:underline [&::-webkit-details-marker]:hidden " + summaryClassName}
        title={name + " · " + detail}
      >
        {name}
      </summary>
      <p className="mt-1 [overflow-wrap:anywhere]">{detail}</p>
    </details>
  );
}
