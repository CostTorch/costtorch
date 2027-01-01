import { createContext, useContext } from 'react'

export const AccessContext = createContext({mode:'private',role:null,can_read:false,can_write:false})
export function useAccess() { return useContext(AccessContext) }
