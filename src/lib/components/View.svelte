<script lang="ts">
  import type { State, ValidatedState } from '#lib/types.js';
  import { recordRenderTime, shouldRefreshView } from '#lib/util/autoSync.js';
  import { render as renderDiagram } from '#lib/util/mermaid.js';
  import { PanZoomState } from '#lib/util/panZoom.js';
  import { fileState } from '#lib/util/fileState.svelte.js';
  import {
    inputState,
    setRenderedSvg,
    updateCode,
    updateCodeStore,
    updateViewport,
    validatedState
  } from '#lib/util/state.svelte.js';
  import uniqueID from 'lodash-es/uniqueId';
  import type { MermaidConfig } from 'mermaid';
  import { mode } from 'mode-watcher';
  import { onMount } from 'svelte';
  import { Svg2Roughjs } from 'svg2roughjs';

  let {
    panZoomState = new PanZoomState(),
    shouldShowGrid = true,
    onRevealAst
  }: {
    panZoomState?: PanZoomState;
    shouldShowGrid?: boolean;
    onRevealAst?: (astId: string) => void;
  } = $props();
  let hasRendered = false;
  let code = '';
  let config = '';
  let container: HTMLDivElement | undefined = $state();
  let rough = false;
  let view: HTMLDivElement | undefined = $state();
  let error = $state(false);
  let panZoom = true;

  // Queue state changes to avoid DOM races; superseded or unmounted renders are skipped (latest wins).
  let pendingStateChange = Promise.resolve();
  let renderSeq = 0;
  let unmounted = false;
  const isStale = (seq: number) => seq !== renderSeq;

  // Set up panZoom state observer to update the store when pan/zoom changes
  const setupPanZoomObserver = () => {
    panZoomState.onPanZoomChange = (pan, zoom) => {
      updateViewport(pan, zoom);
    };
  };

  const handlePanZoom = (state: State, graphDiv: SVGSVGElement) => {
    try {
      panZoomState.updateElement(graphDiv, state);
    } catch (error) {
      console.error('PanZoom error:', error);
    }
  };

  const handleStateChange = async (state: ValidatedState, seq: number) => {
    if (isStale(seq) || !container) {
      return;
    }
    if (state.error !== undefined) {
      error = true;
      return;
    }
    error = false;
    const nextPanZoom = state.panZoom ?? true;
    // Do not render if there is no change in Code/Config/Rough/PanZoom
    if (
      hasRendered &&
      code === state.code &&
      config === state.mermaid &&
      rough === state.rough &&
      panZoom === nextPanZoom
    ) {
      return;
    }
    if (!shouldRefreshView()) {
      return;
    }

    let didRender = false;
    let startTime = 0;
    try {
      const scroll = view?.parentElement?.scrollTop;

      if (!state.code.trim()) {
        container.innerHTML = '';
        setRenderedSvg(null);
        hasRendered = true;
        code = state.code;
        config = state.mermaid;
        rough = state.rough;
        panZoom = nextPanZoom;
        recordRenderTime(0, () => {});
        return;
      }

      didRender = true;
      startTime = Date.now();
      const viewID = uniqueID('graph-');
      const { svg, bindFunctions } = await renderDiagram(
        JSON.parse(state.mermaid || '{}') as MermaidConfig,
        state.code,
        viewID
      );
      if (isStale(seq)) {
        return;
      }

      if (svg.length > 0) {
        // Invalidate cache before mutating the container so a partial failure
        // (e.g. svg2roughjs throwing after innerHTML is replaced) forces a re-render
        // even if the user reverts to the previously rendered input.
        hasRendered = false;
        // eslint-disable-next-line svelte/no-dom-manipulating
        container.innerHTML = svg;
        let graphDiv = container.querySelector<SVGSVGElement>(':scope > svg');
        if (!graphDiv) {
          throw new Error('graph-div not found');
        }
        if (state.rough) {
          const svg2roughjs = new Svg2Roughjs('#container');
          svg2roughjs.svg = graphDiv;
          await svg2roughjs.sketch();
          graphDiv.remove();
          if (isStale(seq)) {
            return;
          }
          const sketch = container.querySelector<SVGSVGElement>(':scope > svg');
          if (!sketch) {
            throw new Error('sketch not found');
          }
          const height = sketch.getAttribute('height');
          const width = sketch.getAttribute('width');
          sketch.setAttribute('id', 'graph-div');
          sketch.setAttribute('height', '100%');
          sketch.setAttribute('width', '100%');
          sketch.setAttribute('viewBox', `0 0 ${width} ${height}`);
          sketch.style.maxWidth = '100%';
          graphDiv = sketch;
        } else {
          graphDiv.setAttribute('height', '100%');
          graphDiv.style.maxWidth = '100%';
          if (bindFunctions) {
            const boundCode = state.code;
            const boundTabId = fileState.activeTabId;
            bindFunctions(container, {
              source: boundCode,
              rerender: async (nextCode) => {
                if (
                  error ||
                  fileState.activeTabId !== boundTabId ||
                  inputState.code !== boundCode
                ) {
                  return;
                }
                if (boundTabId) {
                  fileState.updateTabCode(boundTabId, nextCode);
                }
                updateCode(nextCode);
              }
            });
          }
        }
        // Capture a clean snapshot before svg-pan-zoom strips viewBox and wraps the viewport.
        const box = graphDiv.getBoundingClientRect();
        const viewBox = graphDiv.viewBox?.baseVal;
        const width = viewBox && viewBox.width > 0 ? viewBox.width : box.width;
        const height = viewBox && viewBox.height > 0 ? viewBox.height : box.height;
        setRenderedSvg({
          svg: graphDiv.cloneNode(true) as SVGSVGElement,
          width,
          height
        });
        if (nextPanZoom) {
          handlePanZoom(state, graphDiv);
        }
      } else {
        setRenderedSvg(null);
      }
      if (view?.parentElement && scroll) {
        view.parentElement.scrollTop = scroll;
      }
      hasRendered = true;
      code = state.code;
      config = state.mermaid;
      rough = state.rough;
      panZoom = nextPanZoom;
      error = false;
    } catch (error_) {
      hasRendered = false;
      if (!isStale(seq)) {
        console.error('view fail', error_);
        error = true;
      }
    } finally {
      if (didRender && !unmounted) {
        const renderTime = Date.now() - startTime;
        recordRenderTime(renderTime, () => {
          updateCodeStore({});
        });
      }
    }
  };

  const handleDoubleClick = (event: MouseEvent) => {
    if (
      !onRevealAst ||
      error ||
      !container ||
      code !== inputState.code ||
      !(event.target instanceof Element)
    ) {
      return;
    }
    const hit = event.target.closest('[data-ast], .edgeLabel[data-id]');
    if (!hit) {
      return;
    }
    let astId = hit.getAttribute('data-ast');
    if (!astId) {
      // Flowchart edge labels sit in a separate SVG layer linked to `.edge` by `data-id`.
      const edgeId = hit.getAttribute('data-id');
      if (edgeId) {
        astId =
          container
            .querySelector(`.edge[data-id="${CSS.escape(edgeId)}"][data-ast]`)
            ?.getAttribute('data-ast') ?? null;
      }
    }
    if (!astId) {
      return;
    }
    window.getSelection()?.removeAllRanges();
    onRevealAst(astId);
  };

  const handlePointerDown = () => {
    // svg-pan-zoom calls preventDefault() on mousedown, which suppresses the
    // browser's default blur of focused inputs (e.g. sidebar inline rename).
    const active = document.activeElement;
    if (
      active instanceof HTMLElement &&
      active !== document.body &&
      view &&
      !view.contains(active)
    ) {
      active.blur();
    }
  };

  onMount(() => {
    setupPanZoomObserver();
    const containerEl = container;
    containerEl?.addEventListener('dblclick', handleDoubleClick);
    containerEl?.addEventListener('pointerdown', handlePointerDown, { capture: true });
    return () => {
      unmounted = true;
      containerEl?.removeEventListener('dblclick', handleDoubleClick);
      containerEl?.removeEventListener('pointerdown', handlePointerDown, { capture: true });
      panZoomState.onPanZoomChange = undefined;
      setRenderedSvg(null);
    };
  });

  $effect(() => {
    const state = validatedState.current;
    const seq = ++renderSeq;
    pendingStateChange = pendingStateChange.then(() =>
      handleStateChange(state, seq).catch(() => {})
    );
    return () => {
      renderSeq++;
    };
  });
</script>

<div
  id="view"
  bind:this={view}
  class={['h-full w-full', shouldShowGrid && `grid-bg-${mode.current}`, error && 'opacity-50']}>
  <div id="container" bind:this={container} class="h-full cursor-default overflow-auto"></div>
</div>

<style>
  .grid-bg-light {
    background-size: 30px 30px;
    background-image: radial-gradient(circle, #e4e4e48c 2px, #0000 2px);
  }

  .grid-bg-dark {
    background-size: 30px 30px;
    background-image: radial-gradient(circle, #46464646 2px, #0000 2px);
  }
</style>
