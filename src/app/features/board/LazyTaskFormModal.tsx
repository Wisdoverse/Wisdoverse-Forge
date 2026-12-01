import { lazy, Suspense, type ComponentProps } from 'react'
import { useTranslation } from 'react-i18next'

const TaskFormModal = lazy(() =>
  import('./TaskFormModal').then((module) => ({ default: module.TaskFormModal }))
)

type Props = Omit<ComponentProps<typeof TaskFormModal>, 'isOpen'> & {
  isOpen: boolean | undefined
}

export function LazyTaskFormModal({ isOpen, ...props }: Props) {
  const { t } = useTranslation()

  // Keep the form mounted after its first use so closing it retains its current behavior.
  if (isOpen === undefined) return null

  return (
    <Suspense
      fallback={
        <p
          role="status"
          className="pointer-events-none absolute bottom-4 right-4 z-50 rounded-card bg-white p-3 text-primary-light shadow dark:bg-surface-dark dark:text-primary-dark"
        >
          {t('appPage.openingTaskForm')}
        </p>
      }
    >
      <TaskFormModal {...props} isOpen={isOpen} />
    </Suspense>
  )
}
