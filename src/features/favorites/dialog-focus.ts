import { nextTick, onBeforeUnmount, onMounted, type Ref } from 'vue'

const controls = 'button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), [tabindex="0"]'

export function useFavoriteDialogFocus(dialog: Ref<HTMLElement | null>, initial: Ref<HTMLElement | null>) {
  const previous = document.activeElement
  onMounted(() => { void nextTick(() => initial.value?.focus()) })
  onBeforeUnmount(() => {
    void nextTick(() => {
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus()
    })
  })

  return (event: KeyboardEvent): void => {
    if (event.key !== 'Tab') return
    const buttons = [...(dialog.value?.querySelectorAll<HTMLElement>(controls) ?? [])]
      .filter(element => element.getClientRects().length > 0 && element.tabIndex >= 0)
    const first = buttons[0]
    const last = buttons.at(-1)
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault()
      last?.focus()
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault()
      first?.focus()
    }
  }
}
