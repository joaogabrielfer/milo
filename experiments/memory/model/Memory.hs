{-# LANGUAGE CPP, DataKinds, GADTs, LinearTypes, RankNTypes, RoleAnnotations #-}
{-# LANGUAGE ScopedTypeVariables, StandaloneKindSignatures, TypeOperators #-}
{-# OPTIONS_GHC -Wall -Werror=incomplete-patterns #-}

-- | The memory model of this experiment, checked by GHC. Run `./check.sh`.
--
-- Part 1 is the pointer from the picture. Its functions are total: there is no null, no bounds
-- check and no "freed" case, and GHC agrees that nothing is missing.
--
-- Part 2 is what the experiment proposes for Milo: arenas and boxes whose permission is linear.
-- The memory below faults on every bad access, and the programs at the end that would cause one
-- (`-DBAD=n`) must not compile.
module Main (main) where

import Data.Kind (Type)
import qualified Data.IntMap.Strict as M
import GHC.Exts (Any)
import Unsafe.Coerce (unsafeCoerce)

-- ---- Part 1: the type of a heap lists its cells -------------------------------------------------

type Cells :: [Type] -> Type
data Cells h where
  Empty :: Cells '[]
  Cell :: a -> Cells h -> Cells (a : h)

-- | A proof that `h` has an `a`, and a number once the proof is erased.
type At :: [Type] -> Type -> Type
data At h a where
  Head :: At (a : h) a
  Tail :: At h b -> At (a : h) b

-- | There is no case for an empty heap: matching on the pointer has already ruled it out.
readAt :: At h a -> Cells h -> a
readAt Head (Cell a _) = a
readAt (Tail p) (Cell _ rest) = readAt p rest

writeAt :: At h a -> Cells h -> a -> Cells h
writeAt Head (Cell _ rest) a = Cell a rest
writeAt (Tail p) (Cell b rest) a = Cell b (writeAt p rest a)

index :: At h a -> Int
index Head = 0
index (Tail p) = 1 + index p

-- | Counted from the other end of the heap, a pointer is the same number before and after an
-- allocation. So a heap that only grows never has to change the pointers into it, and its list
-- of cells can be hidden behind a name. This step takes us from part 1 to part 2.
address :: Cells h -> At h a -> Int
address h p = size h - 1 - index p

size :: Cells h -> Int
size Empty = 0
size (Cell _ rest) = 1 + size rest

-- ---- Part 2: the list is hidden behind a name, and the permission is linear -------------------------

-- | A value that may be used any number of times (Milo's `Type`; the others are `LinearType`).
data Ur a where
  Ur :: a -> Ur a

-- | The permission to use the memory called `s`.
data Heap s where
  Heap :: M.IntMap Any -> Heap s

-- | Where something is. It can be copied, and does nothing without the permission.
newtype Ptr s a = Ptr Int

type role Ptr nominal nominal

load :: M.IntMap Any -> Int -> a
load cells p = maybe (error "FAULT: this cell isn't there") unsafeCoerce (M.lookup p cells)

-- | `s` is new in every call, as the types of `:>` are in Milo.
arena :: (forall s. Heap s %1 -> Ur r) %1 -> Ur r
arena body = body (Heap M.empty)

alloc :: Heap s %1 -> a -> (Heap s, Ur (Ptr s a))
alloc (Heap cells) a = (Heap (M.insert p (unsafeCoerce a) cells), Ur (Ptr p))
  where p = M.size cells

-- | The function gets a pointer to a cell that isn't filled yet. It has no permission to look.
allocSelf :: Heap s %1 -> (Ptr s a -> a) -> (Heap s, Ur (Ptr s a))
allocSelf (Heap cells) f = (Heap (M.insert p (unsafeCoerce (f (Ptr p))) cells), Ur (Ptr p))
  where p = M.size cells

read' :: Heap s %1 -> Ptr s a -> (Heap s, Ur a)
read' (Heap cells) (Ptr p) = (Heap cells, Ur (load cells p))

write :: Heap s %1 -> Ptr s a -> a -> Heap s
write (Heap cells) (Ptr p) a = Heap (M.insert p (unsafeCoerce a) cells)

free :: Heap s %1 -> ()
free (Heap _) = ()

-- | Gives up writing for good. What is left can be read by anybody.
data Frozen s where
  Frozen :: M.IntMap Any -> Frozen s

freeze :: Heap s %1 -> Ur (Frozen s)
freeze (Heap cells) = Ur (Frozen cells)

readFrozen :: Frozen s -> Ptr s a -> a
readFrozen (Frozen cells) (Ptr p) = load cells p

-- | One owner: pointer and permission in one.
data Box a where
  Box :: a %1 -> Box a

box :: a %1 -> (Box a %1 -> Ur r) %1 -> Ur r
box a body = body (Box a)

unbox :: Box a %1 -> a
unbox (Box a) = a

swap :: Box a %1 -> a %1 -> (Box a, a)
swap (Box a) b = (Box b, a)

-- ---- Programs that are fine ---------------------------------------------------------------------------

done :: () %1 -> r -> Ur r
done () r = Ur r

-- | Two nodes that point at each other, freed together.
data Node s = Node Int (Ptr s (Node s))

cycle' :: Ur [Int]
cycle' = arena (\h -> go1 (allocSelf h (Node 2)))
  where
    go1 :: (Heap s, Ur (Ptr s (Node s))) %1 -> Ur [Int]
    go1 (h, Ur b) = go2 b (alloc h (Node 1 b))
    go2 :: Ptr s (Node s) -> (Heap s, Ur (Ptr s (Node s))) %1 -> Ur [Int]
    go2 b (h, Ur a) = walk 5 a [] (write h b (Node 2 a))
    walk :: Int -> Ptr s (Node s) -> [Int] -> Heap s %1 -> Ur [Int]
    walk 0 _ seen h = done (free h) (reverse seen)
    walk n p seen h = step n seen (read' h p)
    step :: Int -> [Int] -> (Heap s, Ur (Node s)) %1 -> Ur [Int]
    step n seen (h, Ur (Node x p)) = walk (n - 1) p (x : seen) h

frozen :: Ur (Int, Int)
frozen = arena (\h -> go (alloc h 21))
  where
    go :: (Heap s, Ur (Ptr s Int)) %1 -> Ur (Int, Int)
    go (h, Ur p) = twice p (freeze h)
    twice :: Ptr s Int -> Ur (Frozen s) %1 -> Ur (Int, Int)
    twice p (Ur f) = Ur (readFrozen f p, readFrozen f p)

boxes :: Ur String
boxes = box (Ur "old") (\b -> go (swap b (Ur "new ")))
  where
    go :: (Box (Ur String), Ur String) %1 -> Ur String
    go (b, Ur old) = end old (unbox b)
    end :: String -> Ur String %1 -> Ur String
    end old (Ur new) = Ur (new ++ old)

-- ---- Programs that must be rejected ---------------------------------------------------------------------

#if BAD == 1
-- Use after free.
bad :: Ur Int
bad = arena (\h -> go (alloc h 1))
  where
    go :: (Heap s, Ur (Ptr s Int)) %1 -> Ur Int
    go (h, Ur p) = after p (free h) (read' h p)
    after :: Ptr s Int -> () %1 -> (Heap s, Ur Int) %1 -> Ur Int
    after _ () (h, Ur x) = done (free h) x
#elif BAD == 2
-- Double free.
bad :: Ur ()
bad = arena (\h -> both (free h) (free h))
  where
    both :: () %1 -> () %1 -> Ur ()
    both () () = Ur ()
#elif BAD == 3
-- A leak: the heap is never freed.
bad :: Ur Int
bad = arena (\_ -> Ur 1)
#elif BAD == 4
-- A pointer used with another arena's heap.
bad :: Ur Int
bad = arena (\h -> outer (alloc h (1 :: Int)))
  where
    outer :: (Heap s, Ur (Ptr s Int)) %1 -> Ur Int
    outer (h, Ur p) = done (free h) () `andThen` arena (\k -> end (read' k p))
    andThen :: Ur () %1 -> Ur Int %1 -> Ur Int
    andThen (Ur ()) r = r
    end :: (Heap t, Ur Int) %1 -> Ur Int
    end (h, Ur x) = done (free h) x
#elif BAD == 5
-- A pointer that leaves its arena.
bad = arena (\h -> go (alloc h (1 :: Int)))
  where
    go :: (Heap s, Ur (Ptr s Int)) %1 -> Ur (Ptr s Int)
    go (h, Ur p) = done (free h) p
#elif BAD == 6
-- Writing after freezing.
bad :: Ur ()
bad = arena (\h -> go (alloc h (1 :: Int)))
  where
    go :: (Heap s, Ur (Ptr s Int)) %1 -> Ur ()
    go (h, Ur p) = after (freeze h) (free (write h p 2))
    after :: Ur (Frozen s) %1 -> () %1 -> Ur ()
    after (Ur _) () = Ur ()
#elif BAD == 7
-- Changing the type of a cell that others may point to.
bad :: Ur ()
bad = arena (\h -> go (alloc h (1 :: Int)))
  where
    go :: (Heap s, Ur (Ptr s Int)) %1 -> Ur ()
    go (h, Ur p) = done (free (write h p "text")) ()
#elif BAD == 8
-- Part 1: a pointer into an empty heap.
bad :: Int
bad = readAt Head Empty
#endif

main :: IO ()
main = do
  let h0 = Cell "milo" Empty
      name0 = Head
      h1 = Cell (42 :: Int) h0
      age = Head
      name1 = Tail name0
  check "typed heap" (readAt name1 (writeAt name1 h1 "MILO"), readAt age h1) ("MILO", 42)
  check "same address after allocating" (address h0 name0) (address h1 name1)
  check "a cycle in an arena" (unur cycle') [1, 2, 1, 2, 1]
  check "a frozen arena" (unur frozen) (21, 21)
  check "a box" (unur boxes) "new old"
  where
    unur :: Ur a -> a
    unur (Ur a) = a
    check :: (Eq a, Show a) => String -> a -> a -> IO ()
    check what got want
      | got == want = putStrLn ("ok    " ++ what)
      | otherwise = error (what ++ ": " ++ show got)
